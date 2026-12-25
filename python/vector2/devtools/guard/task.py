"""Offline task checks for project security, contracts and migration history."""

import ast
import json
import os
import re
import stat
from collections import Counter
from contextlib import ExitStack
from pathlib import Path

from vector2 import _native
from vector2.devtools.mcp import project as mcp_project
from vector2.devtools.checks import security
from vector2.core.errors import CliError, StartupError
from vector2.core.plan import _join
from vector2.core.unit import COMMAND_METHODS, kebab
from vector2.data.migrate import history
from vector2.data.migrate.catalog import JOB_CLAIM_INDEXES, JOBS, KEYS_MADE_INDEX
from vector2.data.migrate.plan import _column, plan

MESSAGES = {
    "G200": "Complete the security scan. Fix unreadable, invalid or excluded project files and retry.",
    **{f"G2{code[-2:]}": message for code, message in security._MESSAGES.items()},
    "G210": "Declare one App in app.py and pass local units with at least one route, job, event or cache declaration.",
    "G211": "Fix unit member signatures, event, job, route or cache declarations, or path parameters.",
    "G212": "Give units, contract members and overlapping HTTP routes distinct names or paths.",
    "G220": "Restore valid migration snapshots and regenerate unsupported definitions with Vector.",
    "G221": "Replace destructive or unverified migration steps with safe forward changes.",
}

_UNIT = {"vector2.unit", "vector2.core.unit.unit"}
_APP = {"vector2.App", "vector2.api.app.App"}
_MARKS = {
    f"{module}.{mark}": mark
    for module in ("vector2", "vector2.core.unit")
    for mark in ("query", "command", "stream", "contract")
}
_MARKS.update({"vector2.ai.knowledge.rag": "rag", "vector2.ai.knowledge.cag": "cag"})
_MARKS.update({name: "job" for name in mcp_project._JOB})
_MARKS.update({name: "listen" for name in mcp_project._LISTEN})
_JOB_OPTIONS = {"aliases", "allow", "concurrency", "cron", "deadline", "every", "priority", "retries", "timezone"}
_LISTEN_OPTIONS = {"aliases", "concurrency", "deadline", "retries"}
_CACHE_OPTIONS = {"allow", "share", "tags", "ttl"}
_ROUTE_OPTIONS = {
    "query": {"path", "public", "essential", "replica", "allow"},
    "command": {"path", "public", "essential", "allow", "method", "isolation", "idempotent"},
    "stream": {"path", "public", "allow"},
    "rag": {"path", "allow", "mcp", "instruct", "top_k", "min_score"},
    "cag": {"path", "allow", "mcp", "instruct"},
}
_FUNCTIONS = (ast.FunctionDef, ast.AsyncFunctionDef)
_IDENT = r"[A-Za-z_][A-Za-z_0-9]{0,62}"
_SQL_NAME = rf'(?:{_IDENT}|"{_IDENT}")'
_NAMES = rf"{_SQL_NAME}(?:, {_SQL_NAME})*"
_KEY_RULE = re.compile(
    rf"(?:PRIMARY KEY|UNIQUE) \(({_NAMES})\)"
    rf"|FOREIGN KEY \(({_NAMES})\) REFERENCES (?:public\.)?({_SQL_NAME})\(({_NAMES})\)"
    r"(?: ON DELETE (?:CASCADE|RESTRICT|SET NULL))?"
)
_INDEX = re.compile(rf" USING btree \(({_NAMES})\)")
_CHECK_TOKEN = re.compile(
    rf"'(?:[^'\x00]|'')*'|{_SQL_NAME}|[+-]?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?"
    r"|::|>=|<=|=|[()\[\],]| +"
)
_CHECK_WORDS = {"AND", "ANY", "ARRAY", "octet_length", "text", "bigint", "integer",
                "double", "precision", "numeric"}
_CHECK_CALLS = {"ANY", "octet_length"}
_HISTORY_BYTES = 16 * 1024 * 1024
# PostgreSQL's normalized catalog representation of P21's KEYS_TABLE.
_KEYS_SCHEMA = {
    "columns": {
        "tenant": "text NOT NULL", "route": "text NOT NULL", "key": "text NOT NULL",
        "digest": "text NOT NULL", "answer": "text", "made": "timestamp with time zone NOT NULL DEFAULT now()",
    },
    "rules": {"vector2_idempotency_pkey": "PRIMARY KEY (tenant, route, key)"},
    "indexes": {},
}


def _decorator(node):
    return node.func if isinstance(node, ast.Call) else node


def _option(mark, name, default, *, none_default=True):
    if not isinstance(mark, ast.Call):
        return default
    options = security._keywords(mark)
    value = options.get(name)
    if mark.args or None in options or (value is not None and not isinstance(value, ast.Constant)):
        raise ValueError
    return default if value is None or (none_default and value.value is None) else value.value


def _route(base, name, kind, mark, aliases, node=None, dataclasses=frozenset()):
    if isinstance(mark, ast.Call) and not security._keywords(mark).keys() <= _ROUTE_OPTIONS[kind]:
        raise ValueError
    path = _option(mark, "path", f"/{kebab(name)}")
    if kind in ("rag", "cag"):
        method = "POST"
    else:
        method = _option(mark, "method", "POST", none_default=False) if kind == "command" else "GET"
    if not isinstance(path, str) or method not in ("GET", *COMMAND_METHODS):
        raise ValueError
    if kind == "command" and method == "GET":
        raise ValueError
    path = _join(base, path, "")
    params = re.findall(r"\{([^{}]+)\}", path)
    normal = re.sub(r"\{[^{}]+\}", "", path)
    if "{" in normal or "}" in normal or len(params) != len(set(params)):
        raise ValueError
    required = set()
    if node is not None:
        args = node.args
        positional = args.posonlyargs + args.args
        required = {
            arg.arg for arg in positional[1:len(positional) - len(args.defaults)]
            if security._resolve(
                arg.annotation.value if isinstance(arg.annotation, ast.Subscript) else arg.annotation, aliases
            ) not in {"vector2.Caller", "vector2.Inject", "vector2.core.unit.Caller", "vector2.core.unit.Inject"}
        }
    if not set(params) <= required:
        raise ValueError
    if kind == "query" and node is not None and mcp_project.takes_body(
        (mcp_project._type(arg.annotation) for arg in (node.args.posonlyargs + node.args.args)[1:]), dataclasses
    ):
        method = "QUERY"
    return method, re.sub(r"\{[^{}]+\}", "{}", path)


def _page_mark(value, aliases):
    paged = False
    while isinstance(value, ast.Call):
        if paged and _MARKS.get(security._resolve(value.func, aliases)) == "query":
            return ast.Call(func=value.func, args=[], keywords=value.keywords)
        if not isinstance(value.func, ast.Attribute):
            break
        paged |= value.func.attr == "page"
        value = value.func.value
    return None


def _members(unit, marker, aliases, codes, dataclasses=frozenset()):
    routes, marked = [], set()
    names = Counter(child.name for child in unit.body if isinstance(child, _FUNCTIONS))
    for child in unit.body:
        if isinstance(child, (ast.Assign, ast.AnnAssign)):
            names.update(target.id for target in security._targets(child) if isinstance(target, ast.Name))
    try:
        if isinstance(marker, ast.Call) and not security._keywords(marker).keys() <= {"path", "max_inflight"}:
            raise ValueError
        base = _option(marker, "path", f"/{kebab(unit.name)}")
        if not isinstance(base, str) or not base.startswith("/"):
            raise ValueError
    except ValueError:
        codes.add("G211")
        return routes
    for child in unit.body:
        try:
            if isinstance(child, _FUNCTIONS):
                cache_marks = [item for item in child.decorator_list
                               if security._resolve(_decorator(item), aliases) in mcp_project._CACHED]
                decorators = [(item, _MARKS.get(security._resolve(_decorator(item), aliases)))
                              for item in child.decorator_list]
                found = [(item, kind) for item, kind in decorators if kind is not None]
                if cache_marks:
                    cache, = cache_marks
                    if (not isinstance(child, ast.AsyncFunctionDef) or child.returns is None
                            or not isinstance(cache, ast.Call) or cache.args
                            or not security._keywords(cache).keys() <= _CACHE_OPTIONS
                            or "ttl" not in security._keywords(cache)
                            or any(kind not in ("contract", "query") for _, kind in found)):
                        raise ValueError
                    routes.append(("cached", f"{unit.name}.{child.name}"))
                    if not found:
                        found.append((cache, "cached"))
                if not found:
                    continue
                marked.add(child.name)
                (mark, kind), = found
                args = child.args
                positional = args.posonlyargs + args.args
                params = positional[1:] + args.kwonlyargs + [p for p in (args.vararg, args.kwarg) if p]
                if (not positional or len(positional) <= len(args.defaults)
                        or any(p.annotation is None for p in params)
                        or any(security._resolve(item, aliases) in ("staticmethod", "classmethod", "property",
                               "builtins.staticmethod", "builtins.classmethod", "builtins.property")
                               for item in child.decorator_list)):
                    raise ValueError
                if kind == "cached":
                    if args.vararg or args.kwarg:
                        raise ValueError
                elif kind == "contract":
                    if child.returns is None or isinstance(mark, ast.Call):
                        raise ValueError
                elif kind == "job":
                    if (not isinstance(child, ast.AsyncFunctionDef) or child.returns is None
                            or len(args.posonlyargs) > 1 or args.vararg or args.kwarg
                            or isinstance(mark, ast.Call) and (
                                mark.args or not security._keywords(mark).keys() <= _JOB_OPTIONS
                            )):
                        raise ValueError
                    routes.append(("job", f"{unit.name}.{child.name}"))
                elif kind == "listen":
                    if (not isinstance(child, ast.AsyncFunctionDef) or not isinstance(child.returns, ast.Constant)
                            or child.returns.value not in (None, "None") or len(positional) != 2 or args.defaults
                            or args.kwonlyargs or args.vararg or args.kwarg or not isinstance(mark, ast.Call)
                            or len(mark.args) != 1 or not isinstance(mark.args[0], ast.Name | ast.Attribute)
                            or not security._keywords(mark).keys() <= _LISTEN_OPTIONS):
                        raise ValueError
                    routes.append(("listener", f"{unit.name}.{child.name}"))
                else:
                    if len(args.posonlyargs) > 1 or args.kwonlyargs or args.vararg or args.kwarg:
                        raise ValueError
                    routes.append(_route(base, child.name, kind, mark, aliases, child, dataclasses))
            elif isinstance(child, (ast.Assign, ast.AnnAssign)) and (mark := _page_mark(child.value, aliases)):
                for target in security._targets(child):
                    if isinstance(target, ast.Name) and not target.id.startswith("_"):
                        marked.add(target.id)
                        routes.append(_route(base, target.id, "query", mark, aliases))
            elif isinstance(child, ast.Assign | ast.AnnAssign) and any(
                isinstance(target, ast.Name) and target.id == "publishes" for target in security._targets(child)
            ):
                if not isinstance(child.value, ast.Tuple) or any(
                    not isinstance(item, ast.Name | ast.Attribute) for item in child.value.elts
                ):
                    raise ValueError
                marked.add("publishes")
                routes.extend(("event", f"{unit.name}.{security._resolve(item, aliases)}") for item in child.value.elts)
        except (StartupError, ValueError):
            codes.add("G211")
    if any(names[name] > 1 for name in marked):
        codes.add("G212")
    return routes


def _module_name(path):
    return ".".join(path.parts[:-1] if path.stem == "__init__" else path.with_suffix("").parts)


def _contracts(root, codes):
    dataclasses = mcp_project.dataclass_names(root)
    files = mcp_project._ProjectFiles(root)
    units, app_units = {}, []
    for path, data in files:
        try:
            _, tree = files.source(data)
            compile(tree, "<project>", "exec")
        except (SyntaxError, LookupError, ValueError, RecursionError):
            codes.add("G211")
            continue
        module = _module_name(path)
        aliases = mcp_project._aliases(tree.body, path)
        for node in tree.body:
            if isinstance(node, ast.ClassDef):
                for mark in node.decorator_list:
                    if security._resolve(_decorator(mark), aliases) in _UNIT:
                        key = f"{module}.{node.name}"
                        if key in units:
                            codes.add("G212")
                        units[key] = _members(node, mark, aliases, codes, dataclasses)
            elif (path == Path("app.py") and isinstance(node, (ast.Assign, ast.AnnAssign))
                  and isinstance(node.value, ast.Call) and security._resolve(node.value.func, aliases) in _APP):
                app_units.append([
                    f"{module}.{arg.id}" if isinstance(arg, ast.Name) and arg.id not in aliases
                    else security._resolve(arg, aliases)
                    for arg in node.value.args
                ])
    if files.skipped or files.filtered:
        codes.add("G200")
    if len(app_units) != 1 or any(name not in units for name in app_units[0]):
        codes.add("G210")
        return
    selected = app_units[0]
    routes = [route for name in selected for route in units[name]]
    if not routes:
        codes.add("G210")
    if (len(set(routes)) != len(routes)
            or len({name.rsplit(".", 1)[-1] for name in selected}) != len(selected)):
        codes.add("G212")


def _sql_names(value):
    return {part.strip('"') for part in value.split(", ")}


def _check_rule(value, columns):
    if not value.startswith("CHECK (") or not value.endswith(")"):
        return False
    # Restrict checks to model expressions and PostgreSQL's normalized casts.
    # A literal remains one token even when it contains quotes or SQL punctuation.
    pending, previous, offset = [], "", 6
    for match in _CHECK_TOKEN.finditer(value, 6):
        token = match[0]
        if match.start() != offset:
            return False
        offset = match.end()
        if token.startswith(" "):
            continue
        if token in ("(", "["):
            if token == "(" and previous and previous not in (*_CHECK_CALLS, "(", "AND"):
                return False
            if token == "[" and previous != "ARRAY":
                return False
            pending.append(")" if token == "(" else "]")
        elif token in (")", "]"):
            if not pending or token != pending.pop():
                return False
        elif re.fullmatch(_SQL_NAME, token) and token not in _CHECK_WORDS and token.strip('"') not in columns:
            return False
        previous = token
    if offset != len(value) or pending:
        return False
    _native.guard_sql(f"SELECT 1 WHERE {value[6:]}", False, False)
    return True


def _snapshot(schema, renames):
    if not isinstance(schema, dict) or not isinstance(renames, dict) or len(schema) > 1000:
        raise ValueError
    if any(not re.fullmatch(rf"{_IDENT}(?:\.{_IDENT})?", source)
           or not isinstance(target, str) or not re.fullmatch(_IDENT, target)
           for source, target in renames.items()):
        raise ValueError
    for table, spec in schema.items():
        if (not re.fullmatch(_IDENT, table) or not isinstance(spec, dict)
                or set(spec) != {"columns", "indexes", "rules"}):
            raise ValueError
        for entries in spec.values():
            if not isinstance(entries, dict) or any(
                not re.fullmatch(_IDENT, name) or not isinstance(value, str)
                for name, value in entries.items()
            ):
                raise ValueError
        columns = spec["columns"]
        if not columns:
            raise ValueError
        for value in columns.values():
            _column(value)
        for name, value in spec["indexes"].items():
            if table == JOBS and JOB_CLAIM_INDEXES.get(name) == value:
                continue
            if not (match := _INDEX.fullmatch(value)) or not _sql_names(match[1]) <= columns.keys():
                raise ValueError
        for value in spec["rules"].values():
            match = _KEY_RULE.fullmatch(value)
            if match and _sql_names(match[1] or match[2]) <= columns.keys():
                if match[3] is None:
                    continue
                target = schema.get(match[3].strip('"'))
                if isinstance(target, dict) and isinstance(target.get("columns"), dict):
                    if _sql_names(match[4]) <= target["columns"].keys():
                        continue
            if not _check_rule(value, columns):
                raise ValueError


def _unique_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError
    return obj


def _lstat(path, parent):
    return path.lstat() if parent is None else os.stat(path.name, dir_fd=parent, follow_symlinks=False)


def _migration_files(root):
    root, expected = mcp_project._project_root(root)
    with ExitStack() as stack:
        parent = mcp_project._open_directory(root, expected, None)
        if parent is not None:
            stack.callback(os.close, parent)
        folder = root / "migrations"
        try:
            expected = _lstat(folder, parent)
        except FileNotFoundError:
            return
        if not mcp_project._ordinary(expected) or not stat.S_ISDIR(expected.st_mode):
            raise ValueError
        directory = mcp_project._open_directory(folder, expected, parent)
        if directory is not None:
            stack.callback(os.close, directory)
        names = []
        with os.scandir(folder if directory is None else directory) as entries:
            for count, entry in enumerate(entries, 1):
                if count > mcp_project._MAX_ENTRIES:
                    raise ValueError
                if entry.name.endswith(".json"):
                    if len(names) == 1000:
                        raise ValueError
                    names.append(entry.name)
        total = 0
        for name in sorted(names):
            path = folder / name
            info = _lstat(path, directory)
            if (not mcp_project._ordinary(info) or not stat.S_ISREG(info.st_mode)
                    or info.st_nlink != 1 or info.st_size > mcp_project._MAX_FILE_BYTES):
                raise ValueError
            raw = mcp_project._read(path, directory, info)
            total += len(raw)
            if len(raw) > mcp_project._MAX_FILE_BYTES or total > _HISTORY_BYTES:
                raise ValueError
            yield name, raw


def _migrations(root, codes, *, approved_destructive=frozenset()):
    previous = []
    files = _migration_files(root)
    with ExitStack() as stack:
        stack.callback(files.close)
        try:
            for name, raw in files:
                data = json.loads(raw, object_pairs_hook=_unique_object)
                if (not isinstance(data, dict)
                        or set(data) != {"format", "version", "name", "schema", "parent", "renames", "checksum"}
                        or type(data["format"]) is not int or type(data["version"]) is not int):
                    raise ValueError
                checksum = data.pop("checksum")
                _snapshot(data["schema"], data["renames"])
                revision = history._revision(data, previous)
                if checksum != revision.checksum or name != history._filename(revision):
                    raise ValueError
                before = previous[-1].schema if previous else {}
                if revision.schema[history.KEYS] not in (_KEYS_SCHEMA, _KEYS_SCHEMA | {"indexes": KEYS_MADE_INDEX}):
                    codes.add("G221")
                steps = plan(before, revision.schema, revision.renames)
                if (revision.checksum not in approved_destructive
                        and any(step.risk == "destructive" for step in steps)):
                    codes.add("G221")
                previous.append(revision)
        except (OSError, CliError, ValueError, KeyError, TypeError, RecursionError):
            codes.add("G220")


def check_task(root: Path) -> list[str]:
    """Return unique task violation codes without executing project code."""
    codes = set()
    try:
        scan = mcp_project.invoke(root, "security_scan", {})
        if not scan["complete"]:
            codes.add("G200")
        codes.update(f"G2{item['code'][-2:]}" for item in scan["findings"])
        _contracts(root, codes)
    except (OSError, ValueError, RecursionError):
        codes.add("G200")
    _migrations(root, codes)
    return sorted(codes)
