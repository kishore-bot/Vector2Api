"""Bounded static project inspection for the local MCP server."""

import ast
import io
import math
import os
import re
import stat
import tokenize
import tomllib
from collections import Counter
from collections.abc import Iterable, Iterator
from graphlib import CycleError, TopologicalSorter
from itertools import islice
from pathlib import Path

from vector2.core import osfs
from vector2.devtools.checks import security

_SKIP = {"__pycache__", "build", "dist", "node_modules", "site-packages", "target", "vendor", "venv"}
_CONFIG = {"vector.toml", "pyproject.toml"}
_CONFIG_SECTIONS = ("app", "auth", "database", "flavors", "jobs", "limits", "pulse", "server")
_OPERATIONS = {"vector2.query", "vector2.command", "vector2.stream"}
_JOB = {"vector2.job", "vector2.jobs.api.job", "vector2.jobs.job"}
_EVENT = {"vector2.event", "vector2.events.event", "vector2.events.api.event"}
_LISTEN = {"vector2.listen", "vector2.events.listen", "vector2.events.api.listen"}
_CACHED = {"vector2.cached", "vector2.core.caching.cached"}
_CACHE_TAG = re.compile(r"[A-Za-z0-9_.:-]{1,128}")
_FUNCTIONS = (ast.FunctionDef, ast.AsyncFunctionDef)
_MAX_ENTRIES = 4096
_MAX_FILES = 128
_MAX_FILE_BYTES = 128 * 1024
_MAX_NODES = 20_000
_MAX_DEPTH = 12
_MAX_FINDINGS = 100
_REDACTED = "<redacted>"
_PRIVATE_WORDS = re.compile(
    r"(?:^|_)(?:credentials?|passwords?|passwd|secrets?|tokens?|vaults?|dotenv|env|"
    r"keystores?|keyrings?|(?:api|access|private|signing|ssh|client|service_account)_?keys?|"
    r"id_(?:rsa|dsa|ecdsa|ed25519))(?:_|$)"
)
_TOKEN_MARKERS = re.compile(
    r"gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{30,}|"
    r"(?:AKIA|ASIA)[A-Z0-9]{16}|(?:sk|rk)[-_](?:live|test|proj|ant)[-_][A-Za-z0-9_-]{12,}|"
    r"(?:sk|hf|npm)_[A-Za-z0-9]{20,}|(?:xox[baprs]|glpat|pypi)[-_][A-Za-z0-9_-]{20,}|"
    r"AIza[A-Za-z0-9_-]{35}|eyJ[A-Za-z0-9_]{24,}"
)
_CAMEL_CASE = re.compile(r"(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])")
_WORD_SEPARATOR = re.compile(r"[^a-z0-9]+")
_ROUTE_TEMPLATE = re.compile(r"/[a-zA-Z0-9/{}._-]{0,255}")
_PRIVATE_SUFFIXES = {".key", ".pem", ".p12", ".pfx", ".jks", ".keystore", ".kdbx"}
_PRIVATE_CONFIG_FIELDS = {"key", "dsn", "database_url", "connection_string", "connection_uri"}


def _words(name: str) -> str:
    return _WORD_SEPARATOR.sub("_", _CAMEL_CASE.sub("_", name).casefold())


def _credential_marker(text: str) -> bool:
    return bool(_TOKEN_MARKERS.search(text) or security._CREDENTIAL.search(text))


def _private_name(name: str) -> bool:
    return bool(_PRIVATE_WORDS.search(_words(name)) or _credential_marker(name))


def _ordinary(info: os.stat_result) -> bool:
    return not (stat.S_ISLNK(info.st_mode)
                or getattr(info, "st_file_attributes", 0) & getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0))


def _project_root(path: Path) -> tuple[Path, os.stat_result]:
    try:
        info = path.lstat()
        if not _ordinary(info) or not stat.S_ISDIR(info.st_mode):
            raise OSError("Invalid project root")
        return path.resolve(strict=True), info
    except (OSError, RuntimeError):
        raise ValueError("Choose an existing project directory") from None


def _open_directory(path: Path, expected: os.stat_result, parent: int | None) -> int | None:
    if os.scandir in os.supports_fd and hasattr(os, "O_NOFOLLOW"):
        fd = os.open(path.name if parent is not None else path,
                     os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
        try:
            if os.path.samestat(os.fstat(fd), expected):
                return fd
        except OSError:
            os.close(fd)
            raise
        os.close(fd)
    elif path.resolve(strict=True) == path:
        return None
    raise OSError("Directory changed during inspection")


def _read(path: Path, parent: int | None, expected: os.stat_result) -> bytes:
    if parent is None and osfs.WINDOWS:
        osfs.refuse_link(path)  # No O_NOFOLLOW on Windows: refuse links first.
    flags = os.O_RDONLY | getattr(os, "O_BINARY", 0) | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    fd = os.open(path.name if parent is not None else path, flags, dir_fd=parent)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or not os.path.samestat(info, expected):
            raise OSError("Source changed during inspection")
        return stream.read(_MAX_FILE_BYTES + 1)


class _ProjectFiles:
    # A subclass that needs the whole project raises these.
    most_entries, most_files, most_nodes = _MAX_ENTRIES, _MAX_FILES, _MAX_NODES

    def __init__(self, root: Path, config: bool = False):
        self.root = root
        self.config = config
        self.entries = 0
        self.files = 0
        self.skipped = 0
        self.filtered = 0
        self.nodes = 0

    def __iter__(self):
        root, info = _project_root(self.root)
        for path, data in self._walk(root, info, None, 0, False):
            yield path.relative_to(root), data

    def _walk(self, path: Path, expected: os.stat_result, parent: int | None, depth: int, in_tests: bool):
        fd = None
        try:
            fd = _open_directory(path, expected, parent)
            with os.scandir(path if fd is None else fd) as entries:
                names = []
                for entry in entries:
                    if self.entries >= self.most_entries:
                        self.skipped += 1
                        break
                    self.entries += 1
                    name = entry.name
                    if name.startswith(".") or name.lower() in _SKIP:
                        continue
                    if Path(name).suffix.lower() in _PRIVATE_SUFFIXES or _private_name(name):
                        # Never enter private subtrees. A filtered test suite
                        # must not report success when it omitted a test.
                        if name.endswith(".py") or entry.is_dir(follow_symlinks=False):
                            if in_tests:
                                self.skipped += 1
                            else:
                                self.filtered += 1
                        continue
                    names.append(name)
            for name in sorted(names):
                child = path / name
                try:
                    info = (child.lstat() if fd is None else os.stat(name, dir_fd=fd, follow_symlinks=False))
                    if not _ordinary(info):
                        self.skipped += 1
                        continue
                    if stat.S_ISDIR(info.st_mode):
                        if depth >= _MAX_DEPTH or self.entries >= self.most_entries or self.files >= self.most_files:
                            self.skipped += 1
                        else:
                            yield from self._walk(child, info, fd, depth + 1, in_tests or (depth == 0 and name == "tests"))
                    elif stat.S_ISREG(info.st_mode) and (
                        child.suffix == ".py" or self.config and depth == 0 and name in _CONFIG
                    ):
                        if self.files >= self.most_files or info.st_size > _MAX_FILE_BYTES or info.st_nlink != 1:
                            self.skipped += 1
                            continue
                        self.files += 1
                        data = _read(child, fd, info)
                        if len(data) > _MAX_FILE_BYTES:
                            self.skipped += 1
                        else:
                            yield child, data
                except OSError:
                    self.skipped += 1
        except OSError:
            self.skipped += 1
        finally:
            if fd is not None:
                os.close(fd)

    def source(self, data: bytes) -> tuple[str, ast.Module]:
        encoding, _ = tokenize.detect_encoding(io.BytesIO(data).readline)
        source = data.decode(encoding)
        tree = ast.parse(source)
        pending = [(tree, 0)]
        while pending:
            node, depth = pending.pop()
            self.nodes += 1
            if self.nodes > self.most_nodes or depth > 64:
                raise ValueError("Project syntax exceeds inspection limits")
            pending.extend((child, depth + 1) for child in ast.iter_child_nodes(node))
        return source, tree


def _identifier(name: str) -> str:
    if len(name) <= 80 and name.isidentifier() and not _private_name(name):
        return name
    return _REDACTED


def _type(node: ast.AST | None, depth: int = 0) -> str | None:
    if node is None:
        return None
    if depth >= 5:
        return "…"
    if isinstance(node, ast.Name):
        return _identifier(node.id)
    if isinstance(node, ast.Attribute):
        return _identifier(node.attr)
    if isinstance(node, ast.Constant) and node.value is None:
        return "None"
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.BitOr):
        return f"{_type(node.left, depth + 1)} | {_type(node.right, depth + 1)}"
    if isinstance(node, ast.Subscript):
        origin = _type(node.value, depth + 1)
        items = node.slice.elts if isinstance(node.slice, ast.Tuple) else [node.slice]
        if origin == "Annotated" and items:
            return _type(items[0], depth + 1)
        args = ", ".join(_type(item, depth + 1) for item in items[:8])
        return f"{origin}[{args}]" if len(args) <= 240 else f"{origin}[…]"
    return "…"


def _marks(decorators: list[ast.expr], aliases: dict[str, str]) -> set[str]:
    return {security._resolve(mark.func if isinstance(mark, ast.Call) else mark, aliases) for mark in decorators}


def _aliases(nodes: list[ast.AST], path: Path) -> dict[str, str]:
    aliases = security._aliases(nodes)
    for node in nodes:
        if isinstance(node, ast.ImportFrom) and 0 < node.level <= len(path.parts):
            module = ".".join((*path.parts[:-node.level], *([node.module] if node.module else [])))
            aliases.update((alias.asname or alias.name, f"{module}.{alias.name}".lstrip(".")) for alias in node.names)
    return aliases


def _event_name(node: ast.expr, aliases: dict[str, str]) -> str:
    return _identifier(security._resolve(node, aliases).rsplit(".", 1)[-1])


def _member(unit: str, name: str, kind: str, **details) -> dict:
    safe = _identifier(name)
    return {"name": safe, "qualified_name": f"{unit}.{safe}", "kind": kind, **details}


def _method(unit: str, node: ast.FunctionDef | ast.AsyncFunctionDef, kind: str) -> dict:
    args = node.args
    positional = args.posonlyargs + args.args
    default_at = len(positional) - len(args.defaults)
    pairs = [(param, index >= default_at) for index, param in enumerate(positional) if index]
    pairs.extend((param, default is not None) for param, default in zip(args.kwonlyargs, args.kw_defaults))
    if args.vararg:
        pairs.append((args.vararg, True))
    if args.kwarg:
        pairs.append((args.kwarg, True))
    parameters = [{"name": _identifier(param.arg), "type": _type(param.annotation), "required": not default}
                  for param, default in pairs]
    return _member(unit, node.name, kind, parameters=parameters, returns=_type(node.returns),
                   asynchronous=isinstance(node, ast.AsyncFunctionDef))


def _route_option(mark: ast.expr, name: str, default: str, *, optional: bool = False) -> str | None:
    if not isinstance(mark, ast.Call):
        return default
    options = security._keywords(mark)
    if None in options:
        return None
    value = options.get(name)
    if value is None or (optional and isinstance(value, ast.Constant) and value.value is None):
        return default
    return value.value if isinstance(value, ast.Constant) and isinstance(value.value, str) else None


def _route_details(base: str | None, name: str, kind: str, mark: ast.expr) -> dict:
    from vector2.core.errors import StartupError
    from vector2.core.plan import _join
    from vector2.core.unit import COMMAND_METHODS, kebab

    method = _route_option(mark, "method", "POST") if kind == "command" else "GET"
    path = _route_option(mark, "path", f"/{kebab(name)}", optional=True)
    template = None
    if base is not None and path is not None:
        try:
            template = _join(base, path, "Static route declaration")
        except StartupError:
            pass
    if template is not None and (not _ROUTE_TEMPLATE.fullmatch(template) or _private_name(template)):
        template = _REDACTED
    # `inspect_project` makes it QUERY when the query reads a body.
    methods = COMMAND_METHODS if kind == "command" else ("GET",)
    return {"method": method if method in methods else None, "path": template}


def _cache_declaration(unit: str, node: ast.FunctionDef | ast.AsyncFunctionDef, mark: ast.expr) -> dict:
    from vector2.runtime.scope import seconds

    options = security._keywords(mark) if isinstance(mark, ast.Call) else {}
    ttl = options.get("ttl")
    duration = None
    if isinstance(ttl, ast.Constant) and type(ttl.value) in (str, int, float):
        if not isinstance(ttl.value, str) or len(ttl.value) <= 32:
            try:
                value = seconds(ttl.value)
                if math.isfinite(value) and value > 0:
                    duration = value
            except (TypeError, ValueError, OverflowError):
                pass
    tags = options.get("tags")
    declared_tags = []
    if isinstance(tags, ast.Tuple):
        for tag in tags.elts[:32]:
            if isinstance(tag, ast.Constant) and isinstance(tag.value, str):
                value = tag.value
                if _CACHE_TAG.fullmatch(value) and not _private_name(value):
                    declared_tags.append(value)
    return {"name": f"{unit}.{_identifier(node.name)}", "ttl_seconds": duration,
            "tags": list(dict.fromkeys(declared_tags))}


def _page(unit: str, node: ast.Assign | ast.AnnAssign, aliases: dict[str, str],
          include_routes: bool, base: str | None):
    call = node.value
    paged = False
    while isinstance(call, ast.Call):
        if paged and security._resolve(call.func, aliases) == "vector2.query":
            model = _type(call.args[0]) if call.args else None
            for target in security._targets(node):
                if isinstance(target, ast.Name) and not target.id.startswith("_"):
                    route = _route_details(base, target.id, "page", call) if include_routes else {}
                    yield _member(unit, target.id, "page", model=model, **route)
            break
        if not isinstance(call.func, ast.Attribute):
            break
        paged |= call.func.attr == "page"
        call = call.func.value


def _unit(node: ast.ClassDef, aliases: dict[str, str], unit_marker: ast.expr | None) -> tuple[dict, dict]:
    base = None
    if unit_marker is not None:
        from vector2.core.unit import kebab

        base = _route_option(unit_marker, "path", f"/{kebab(node.name)}", optional=True)
    name = _identifier(node.name)
    operations, members, dependencies, publishes, listeners, cached_methods = [], [], [], [], [], []
    for child in node.body:
        if isinstance(child, _FUNCTIONS):
            marks = _marks(child.decorator_list, aliases)
            cache = None
            if marks & _CACHED:
                mark = next(mark for mark in child.decorator_list if _marks([mark], aliases) & _CACHED)
                cache = _cache_declaration(name, child, mark)
                cached_methods.append(cache)
            if routes := sorted(marks & _OPERATIONS):
                route = routes[0]
                kind = route.removeprefix("vector2.")
                operation = _method(name, child, kind)
                if unit_marker is not None:
                    mark = next(mark for mark in child.decorator_list if route in _marks([mark], aliases))
                    operation.update(_route_details(base, child.name, kind, mark))
                if cache is not None:
                    operation["cache"] = cache
                operations.append(operation)
                members.append(operation)
            elif marks & _JOB:
                job = _method(name, child, "job")
                operations.append(job)
                members.append(job)
            elif marks & _LISTEN:
                mark = next(mark for mark in child.decorator_list if _marks([mark], aliases) & _LISTEN)
                if isinstance(mark, ast.Call) and mark.args:
                    listener = _method(name, child, "listener")
                    listener["event"] = _event_name(mark.args[0], aliases)
                    listeners.append(listener)
            elif "vector2.contract" in marks:
                member = _method(name, child, "contract")
                if cache is not None:
                    member["cache"] = cache
                members.append(member)
            elif cache is not None:
                members.append(_member(name, child.name, "cached", cache=cache))
        elif isinstance(child, (ast.Assign, ast.AnnAssign)):
            if (any(isinstance(target, ast.Name) and target.id == "publishes" for target in security._targets(child))
                    and isinstance(child.value, ast.Tuple)):
                publishes.extend(_event_name(value, aliases) for value in child.value.elts)
            operations.extend(_page(name, child, aliases, unit_marker is not None, base))
            if (isinstance(child, ast.AnnAssign) and isinstance(child.target, ast.Name)
                    and child.value is None and isinstance(child.annotation, (ast.Name, ast.Attribute))):
                dep = security._resolve(child.annotation, aliases).rsplit(".", 1)[-1]
                dependencies.append({"name": _identifier(child.target.id), "type": _identifier(dep)})
    unit = {"name": name, "operations": operations, "dependencies": dependencies}
    contract = {"name": name, "members": members}
    if publishes:
        unit["publishes"] = contract["publishes"] = sorted(set(publishes))
    if listeners:
        unit["listeners"] = listeners
    if cached_methods:
        unit["cached_methods"] = cached_methods
    return unit, contract


def _schema(node: ast.ClassDef, aliases: dict[str, str]) -> dict | None:
    bases = {security._resolve(base, aliases) for base in node.bases}
    if _marks(node.decorator_list, aliases) & _EVENT:
        kind = "event"
    elif bases & {"vector2.Model", "vector2.data.model.Model"}:
        kind = "model"
    elif bases & {"typing.TypedDict", "typing_extensions.TypedDict"}:
        kind = "typed_dict"
    elif "dataclasses.dataclass" in _marks(node.decorator_list, aliases):
        kind = "dataclass"
    else:
        return None
    fields = [{"name": _identifier(child.target.id), "type": _type(child.annotation),
               "has_default": child.value is not None}
              for child in node.body if isinstance(child, ast.AnnAssign) and isinstance(child.target, ast.Name)]
    return {"name": _identifier(node.name), "kind": kind, "fields": fields}


def dataclass_names(root: Path) -> set[str]:
    """Names of the dataclasses in the project, for `takes_body`."""
    names = set()
    files = _ProjectFiles(root)
    for path, data in files:
        try:
            _, tree = files.source(data)
        except (SyntaxError, LookupError, ValueError, RecursionError):
            continue
        aliases = _aliases(tree.body, path)
        names.update(schema["name"] for node in tree.body if isinstance(node, ast.ClassDef)
                     and (schema := _schema(node, aliases)) and schema["kind"] == "dataclass")
    names.discard(_REDACTED)
    return names


def takes_body(types: Iterable[str | None], dataclasses: set[str]) -> bool:
    """Whether a `@query` with parameters of these types reads a body, and so is served with
    QUERY instead of GET. Static code sees only names: a list, or a dataclass of the project."""
    return any(kind is not None and (kind in dataclasses or kind.startswith("list[")) for kind in types)


def _architecture(units: list[dict], skipped: int) -> dict:
    names = Counter(unit["name"] for unit in units)
    edges = sorted({(unit["name"], dep["type"]) for unit in units for dep in unit["dependencies"]
                    if names[dep["type"]] == 1 and names[unit["name"]] == 1})
    issues = [{"code": "duplicate_unit", "unit": name} for name, count in sorted(names.items()) if count > 1]
    graph = TopologicalSorter()
    for source, target in edges:
        graph.add(source, target)
    try:
        graph.prepare()
    except CycleError as error:
        issues.append({"code": "dependency_cycle", "units": error.args[1]})
    return {"ok": not issues and not skipped, "complete": not skipped, "skipped": skipped, "issues": issues,
            "dependencies": [{"from": source, "to": target} for source, target in edges]}


def inspect_project(root: Path, *, include_routes: bool = False) -> dict:
    """Describe the unit declarations, contracts and schemas under a project root."""
    units, contracts, schemas = [], [], []
    files = _ProjectFiles(root)
    native_extensions = False
    agents = False
    gateway = False
    retrieval = False
    for path, data in files:
        try:
            _, tree = files.source(data)
            aliases = _aliases(tree.body, path)
            native_extensions |= any(
                isinstance(node, ast.Call) and security._resolve(node.func, aliases) == "vector2.NativeExtension"
                for node in ast.walk(tree)
            )
            agents |= any(
                isinstance(node, ast.Call) and security._resolve(node.func, aliases) == "vector2.agent_flow"
                for node in ast.walk(tree)
            )
            gateway |= any(
                isinstance(node, ast.Call) and security._resolve(node.func, aliases) == "vector2.ai.gateway.AI"
                for node in ast.walk(tree)
            )
            retrieval |= any(
                isinstance(node, ast.Call) and security._resolve(node.func, aliases) == "vector2.rag.Rag"
                for node in ast.walk(tree)
            )
            for node in tree.body:
                if not isinstance(node, ast.ClassDef):
                    continue
                if "vector2.unit" in _marks(node.decorator_list, aliases):
                    unit_marker = (next(mark for mark in node.decorator_list if "vector2.unit" in _marks([mark], aliases))
                                   if include_routes else None)
                    unit, contract = _unit(node, aliases, unit_marker)
                    units.append(unit)
                    contracts.append(contract)
                elif schema := _schema(node, aliases):
                    schemas.append(schema)
        except (SyntaxError, LookupError, ValueError, RecursionError):
            files.skipped += 1
    dataclasses = {schema["name"] for schema in schemas if schema["kind"] == "dataclass"} - {_REDACTED}
    for unit in units:
        for operation in unit["operations"]:
            if (operation["kind"] == "query" and operation.get("method") == "GET"
                    and takes_body((p["type"] for p in operation["parameters"]), dataclasses)):
                operation["method"] = "QUERY"
    for collection in (units, contracts, schemas):
        collection.sort(key=lambda item: item["name"])
    docs = [{"name": unit["name"], "operations": [operation["qualified_name"] for operation in unit["operations"]]}
            for unit in units]
    project = {"units": units, "contracts": contracts, "schemas": schemas, "docs": docs,
               "architecture": _architecture(units, files.skipped + files.filtered)}
    events = [{"unit": unit["name"], "kind": "publishes", "event": event}
              for unit in units for event in unit.get("publishes", [])]
    events.extend({"unit": unit["name"], "kind": "listens", "event": listener["event"], "listener": listener["name"]}
                  for unit in units for listener in unit.get("listeners", []))
    if events:
        project["events"] = events
    if caches := [cache for unit in units for cache in unit.get("cached_methods", ())]:
        project["cached_methods"] = caches
    if native_extensions:
        project["native_extensions"] = {"mode": "trusted", "abi": "1.0"}
    if agents:
        project["agent_streams"] = True
    if gateway:
        project["model_gateway"] = {"metering": "postgresql", "scope": "tenant-and-user"}
    if retrieval:
        project["retrieval"] = {"backend": "pgvector", "tenant_scoped": True}
    transports = config_summary(root).get("transports", [])
    if any(op["kind"] == "stream" for unit in units for op in unit["operations"]):
        transports.append("SSE")
    if transports:
        project["transports"] = transports
    if any(operation["kind"] != "job" for unit in units for operation in unit["operations"]):
        project["exports"] = ["openapi", "postman", "bruno"]
    return project


def _has_sensitive_config(config: dict) -> bool:
    pending = [config]
    while pending:
        value = pending.pop()
        if isinstance(value, dict):
            if any(_words(key) in _PRIVATE_CONFIG_FIELDS or _private_name(key) for key in value):
                return True
            pending.extend(value.values())
        elif isinstance(value, list):
            pending.extend(value)
        elif isinstance(value, str) and _credential_marker(value):
            return True
    return False


def config_summary(root: Path) -> dict:
    """Report known configuration sections and whether sensitive fields are present."""
    root, expected = _project_root(root)
    path = root / "vector.toml"
    summary = {"present": False, "complete": False, "sections": []}
    fd = None
    try:
        fd = _open_directory(root, expected, None)
        try:
            info = path.lstat() if fd is None else os.stat(path.name, dir_fd=fd, follow_symlinks=False)
        except FileNotFoundError:
            summary["complete"] = True
            return summary
        summary["present"] = True
        if (not _ordinary(info) or not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
                or info.st_size > _MAX_FILE_BYTES):
            return summary
        data = _read(path, fd, info)
        if len(data) > _MAX_FILE_BYTES:
            return summary
        config = tomllib.loads(data.decode("utf-8"))
    except (OSError, ValueError, RecursionError):
        return summary
    finally:
        if fd is not None:
            os.close(fd)
    summary["complete"] = True
    summary["sections"] = [name for name in _CONFIG_SECTIONS if isinstance(config.get(name), dict)]
    server = config.get("server")
    if isinstance(server, dict):
        transports = [name for name, enabled in (
            ("HTTP/2", server.get("http_tcp") is True),
            ("HTTP/1.1", server.get("http_tcp") is True),
            ("gRPC", server.get("grpc") is True),
            ("GraphQL", server.get("graphql") is True),
            ("WebSocket", type(server.get("websocket_origins")) is list),
            ("WebTransport", type(server.get("webtransport_port")) is int),
        ) if enabled]
        if transports:
            summary["transports"] = transports
    if _has_sensitive_config(config):
        summary["secrets"] = _REDACTED
    return summary


def _scan(root: Path) -> dict:
    files = _ProjectFiles(root, config=True)
    findings = []
    for _, line, code in _scanned(files):
        if len(findings) >= _MAX_FINDINGS:
            return {"ok": False, "complete": False, "findings": findings}
        findings.append({"code": code, "line": line, "message": security._MESSAGES[code]})
    complete = not (files.skipped or files.filtered)
    return {"ok": not findings and complete, "complete": complete, "findings": findings}


def scan_places(root: Path) -> list[tuple[str, int, str]]:
    """The findings of the security scan as file, line and code."""
    return list(islice(_scanned(_ProjectFiles(root, config=True)), _MAX_FINDINGS))


def _scanned(files: _ProjectFiles) -> Iterator[tuple[str, int, str]]:
    for path, data in files:
        try:
            if path.suffix == ".py":
                source, _ = files.source(data)
                results, comments = security._source(source)
            else:
                results, comments = security._config(data.decode("utf-8"))
            ignores = security._ignored(comments)
            for line, code in sorted(set(results) - ignores):
                yield path.as_posix(), line, code
        except (SyntaxError, LookupError, ValueError, RecursionError, tokenize.TokenError):
            files.skipped += 1


def invoke(root: Path, name: str, arguments: dict) -> dict:
    """Run a static MCP tool with validated arguments and return JSON-compatible data."""
    if name not in ("project_map", "explain", "inspect_unit", "explain_contract", "check_architecture", "security_scan"):
        raise ValueError("Choose a supported project tool")
    if not isinstance(arguments, dict):
        raise ValueError("Provide an object for tool arguments")
    key = "contract" if name == "explain_contract" else "unit" if name in ("explain", "inspect_unit") else None
    if ((arguments and (key is None or set(arguments) != {key}))
            or (not arguments and name in ("inspect_unit", "explain_contract"))):
        raise ValueError("Provide the arguments declared by the tool")
    selection = arguments.get(key)
    if arguments:
        if not isinstance(selection, str) or len(selection) > 161:
            raise ValueError("Provide a valid declaration name")
        parts = selection.split(".", 1) if key == "contract" else [selection]
        if not all(part.isidentifier() for part in parts):
            raise ValueError("Provide a valid declaration name")
    if name == "security_scan":
        return _scan(root)
    project = inspect_project(root)
    if name == "check_architecture":
        return project["architecture"]
    if not arguments:
        return project
    if key == "unit":
        matches = [unit for unit in project["units"] if unit["name"] == selection]
    elif "." in selection:
        matches = [member for contract in project["contracts"] for member in contract["members"]
                   if member["qualified_name"] == selection]
    else:
        matches = [contract for contract in project["contracts"] if contract["name"] == selection]
    if len(matches) != 1:
        raise ValueError("Choose a unique declaration from the project map")
    return matches[0]
