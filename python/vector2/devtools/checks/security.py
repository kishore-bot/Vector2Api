"""Offline source and config checks. Findings never include matched text."""

import ast
import inspect
import io
import re
import textwrap
import tokenize
import tomllib
from collections.abc import Iterator
from pathlib import Path
from typing import TYPE_CHECKING

from vector2.devtools.checks.check import Finding
from vector2.api.load import folder_of
from vector2.core.unit import OPERATION_MARK

if TYPE_CHECKING:
    from vector2.api.app import App

_MESSAGES = {
    "SEC001": "SQL is assembled as text. Use the ORM or bind values with a db.sql t-string",
    "SEC002": "A credential is hardcoded. Remove it, rotate it and load it from the vault",
    "SEC003": "An endpoint has no explicit access rule. Set public=True or set allow to a permission",
    "SEC004": "TLS or authentication checks are weakened. Require verified TLS and signed tokens",
    "SEC005": "An outbound request uses a dynamic destination. Enforce a destination allowlist, including redirects",
}
_IGNORE = re.compile(r"#\s*vector: ignore\[(SEC[0-9]{3})\] because\s+(\S.*)\s*$")
_SKIP = {"__pycache__", "build", "dist", "node_modules", "target", "venv"}
_SQL = re.compile(r"^\s*(?:SELECT|INSERT\s+INTO|UPDATE|DELETE\s+FROM|WITH|CREATE\s+TABLE|ALTER\s+TABLE|DROP\s+TABLE)\b", re.I)
_KEY = re.compile(r"(?:^|_)(?:password|passwd|secret|(?:api|private|access)_?key|token)$", re.I)
_CREDENTIAL = re.compile(
    r"-----BEGIN (?:[A-Z ]+ )?PRIVATE KEY-----|"
    r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{30,}|"
    r"xox[baprs]-[A-Za-z0-9-]{10,}|(?:AKIA|ASIA)[A-Z0-9]{16})\b|"
    r"://[^\s/:@]+:[^\s/@]+@"
)
_ROUTES = {"vector2.query", "vector2.command", "vector2.stream"}
_HTTP = {"get", "post", "put", "patch", "delete", "head", "options", "request", "stream", "urlopen"}
_CLIENTS = {"requests.Session", "httpx.Client", "httpx.AsyncClient", "aiohttp.ClientSession"}
_TLS_SWITCHES = {"verify", "verify_ssl", "check_hostname", "verify_signature", "verify_aud", "verify_iss"}
_WEAK_TLS = {"SSLv2", "SSLv3", "TLSv1", "TLSv1_1", "PROTOCOL_TLSv1", "PROTOCOL_TLSv1_1", "CERT_NONE"}


def scan_project(target: str) -> list[Finding]:
    """Check local files without importing app modules or making network calls."""
    folder = folder_of(target)
    findings = []
    for name in ("vector.toml", "pyproject.toml"):
        path = folder / name
        if path.is_file() and not path.is_symlink():
            findings.extend(_scan_file(path, _config))
    for directory, dirs, files in folder.walk(on_error=lambda error: findings.append(_unreadable(error.filename))):
        dirs[:] = sorted(name for name in dirs if not name.startswith(".") and name not in _SKIP)
        for name in sorted(files):
            path = directory / name
            if path.suffix == ".py" and not path.is_symlink():
                findings.extend(_scan_file(path, _source))
    return sorted(findings, key=lambda finding: (finding.file, finding.line, finding.message))


def check_access(app: "App", target: str) -> Iterator[Finding]:
    """Check access policies that only become visible when routes are compiled."""
    units = {unit.__name__: unit for unit in app._graph.units}
    for operation in app._operations:
        if operation.public or operation.allow:
            continue
        unit, _, member = operation.name.partition(".")
        if unit not in units:
            continue
        cls = units[unit]
        if cls.__module__.startswith("vector2.login."):
            continue    # The ready routes: each is public or needs a token, and nobody can edit them.
        found = None
        for owner in cls.__mro__:
            if member in vars(owner):
                cls, found = owner, vars(owner)[member]
                break
        mark = getattr(found, OPERATION_MARK, found)
        if getattr(getattr(mark, "route", mark), "allow", None) == "signed-in":
            continue    # `allow=SIGNED_IN` says it, although the compiled route has no permission.
        try:
            lines, first = inspect.getsourcelines(cls)
            file = inspect.getsourcefile(cls) or target
        except (OSError, TypeError):
            yield Finding(target, 1, f"SEC003 {_MESSAGES['SEC003']}")
            continue
        source = textwrap.dedent("".join(lines))
        body = ast.parse(source).body[0]
        marks = _member_lines(body, member)
        ignores = _ignored(_comments(source))
        if not any((line, "SEC003") in ignores for line in marks):
            yield Finding(file, first + min(marks) - 1, f"SEC003 {_MESSAGES['SEC003']}")


def _member_lines(cls: ast.AST, name: str) -> set[int]:
    if isinstance(cls, ast.ClassDef):
        for node in cls.body:
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name == name:
                return {node.lineno, *(mark.lineno for mark in node.decorator_list)}
            if isinstance(node, (ast.Assign, ast.AnnAssign)) and any(_name(t) == name for t in _targets(node)):
                return {node.lineno, *(call.lineno for call in ast.walk(node) if isinstance(call, ast.Call))}
    return {1}


def _unreadable(path: str | None) -> Finding:
    return Finding(path or "?", 1, "Cannot read this file for security checks. Check its encoding and permissions")


def _scan_file(path: Path, scan) -> Iterator[Finding]:
    try:
        if path.suffix == ".py":
            with tokenize.open(path) as stream:
                source = stream.read()
        else:
            source = path.read_text(encoding="utf-8")
    except (OSError, SyntaxError, UnicodeError):
        yield _unreadable(str(path))
        return
    try:
        results, comments = scan(source)
    except SyntaxError as error:
        yield Finding(str(path), error.lineno or 1, "Invalid Python syntax. Correct the source before checking")
        return
    except tomllib.TOMLDecodeError as error:
        yield Finding(str(path), error.lineno or 1, "Invalid TOML. Expected valid configuration syntax before checking")
        return
    ignores = _ignored(comments)
    for line, code in sorted(set(results)):
        if (line, code) not in ignores:
            yield Finding(str(path), line, f"{code} {_MESSAGES[code]}")


def _name(node: ast.AST | None) -> str:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        return f"{_name(node.value)}.{node.attr}"
    return ""


def _literal(node: ast.AST | None):
    return node.value if isinstance(node, ast.Constant) else None


def _text(node: ast.AST | None) -> bool:
    return isinstance(_literal(node), (str, bytes)) and bool(node.value)


def _keywords(call: ast.Call) -> dict[str | None, ast.expr]:
    return {keyword.arg: keyword.value for keyword in call.keywords}


def _aliases(nodes: list[ast.AST]) -> dict[str, str]:
    aliases = {}
    for node in nodes:
        if isinstance(node, ast.Import):
            aliases.update((alias.asname, alias.name) for alias in node.names if alias.asname)
        elif isinstance(node, ast.ImportFrom) and node.level == 0 and node.module:
            aliases.update((alias.asname or alias.name, f"{node.module}.{alias.name}") for alias in node.names)
    return aliases


def _resolve(node: ast.AST | None, aliases: dict[str, str]) -> str:
    name = _name(node)
    first, dot, rest = name.partition(".")
    return aliases.get(first, first) + dot + rest


def _targets(node: ast.Assign | ast.AnnAssign) -> list[ast.expr]:
    return node.targets if isinstance(node, ast.Assign) else [node.target]


def _source(source: str):
    tree = ast.parse(source)
    nodes = list(ast.walk(tree))
    aliases = _aliases(nodes)
    clients = {
        _name(target) for node in nodes if isinstance(node, (ast.Assign, ast.AnnAssign))
        if isinstance(node.value, ast.Call) and _resolve(node.value.func, aliases) in _CLIENTS
        for target in _targets(node)
    }
    clients.update(
        _name(node.optional_vars) for node in nodes if isinstance(node, ast.withitem) and node.optional_vars
        if isinstance(node.context_expr, ast.Call) and _resolve(node.context_expr.func, aliases) in _CLIENTS
    )
    findings = list(_endpoints(nodes, aliases))
    for node in nodes:
        if _sql_parts(node):
            findings.append((node.lineno, "SEC001"))
        if _secret(node, aliases):
            findings.append((node.lineno, "SEC002"))
        if isinstance(node, ast.Call):
            findings.extend((node.lineno, code) for code in _calls(node, aliases, clients))
        elif isinstance(node, ast.Dict):
            for key, value in zip(node.keys, node.values):
                if isinstance(name := _literal(key), str) and _weak(name, value):
                    findings.append((key.lineno, "SEC004"))
        elif isinstance(node, (ast.Assign, ast.AnnAssign)):
            if any(_weak(_name(target).rsplit(".", 1)[-1], node.value) for target in _targets(node)):
                findings.append((node.lineno, "SEC004"))
    return findings, _comments(source)


def _comments(source: str) -> list[tuple[int, str, bool]]:
    return [
        (token.start[0], token.string, bool(token.line[:token.start[1]].strip()))
        for token in tokenize.generate_tokens(io.StringIO(source).readline)
        if token.type == tokenize.COMMENT
    ]


def _ignored(comments: list[tuple[int, str, bool]]) -> set[tuple[int, str]]:
    return {(line if inline else line + 1, match[1]) for line, comment, inline in comments
            if (match := _IGNORE.fullmatch(comment))}


def _endpoints(nodes: list[ast.AST], aliases: dict[str, str]) -> Iterator[tuple[int, str]]:
    for cls in nodes:
        if not isinstance(cls, ast.ClassDef) or not any(
            _resolve(mark.func if isinstance(mark, ast.Call) else mark, aliases) == "vector2.unit"
            for mark in cls.decorator_list
        ):
            continue
        for member in cls.body:
            if isinstance(member, (ast.FunctionDef, ast.AsyncFunctionDef)):
                for mark in member.decorator_list:
                    target = mark.func if isinstance(mark, ast.Call) else mark
                    if _resolve(target, aliases) in _ROUTES and _unmarked(mark):
                        yield mark.lineno, "SEC003"
            elif isinstance(member, (ast.Assign, ast.AnnAssign)):
                call = member.value
                has_page = False
                while isinstance(call, ast.Call) and isinstance(call.func, ast.Attribute):
                    if call.func.attr == "page":
                        has_page = True
                    if _resolve(call.func, aliases) == "vector2.query":
                        break
                    call = call.func.value
                if (has_page and isinstance(call, ast.Call)
                        and _resolve(call.func, aliases) == "vector2.query" and _unmarked(call)):
                    yield call.lineno, "SEC003"


def _unmarked(mark: ast.AST) -> bool:
    if not isinstance(mark, ast.Call):
        return True
    options = _keywords(mark)
    if None in options:
        return False  # resolved by the compiled operations
    return all(key not in options or (isinstance(options[key], ast.Constant) and not options[key].value)
               for key in ("public", "allow"))


def _assembled(node: ast.AST | None) -> bool:
    return (isinstance(node, ast.JoinedStr)
            or isinstance(node, ast.BinOp) and isinstance(node.op, (ast.Add, ast.Mod))
            or isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute)
            and node.func.attr in {"format", "join"})


def _sql_parts(node: ast.AST) -> bool:
    if not _assembled(node):
        return False
    # Exclude SQL template strings, whose interpolated fields are bound by Db.
    return any(isinstance(part, ast.Constant) and isinstance(part.value, str) and _SQL.match(part.value)
               for part in ast.walk(node))


def _secret(node: ast.AST, aliases: dict[str, str]) -> bool:
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return bool(_CREDENTIAL.search(node.value))
    if isinstance(node, (ast.Assign, ast.AnnAssign)) and _text(node.value):
        return any(_KEY.search(_name(target).rsplit(".", 1)[-1]) for target in _targets(node))
    if isinstance(node, ast.Dict):
        return any(isinstance(key := _literal(key_node), str) and (
            _KEY.search(key) and _text(value)
            or key.lower() in {"authorization", "proxy-authorization"} and _text(value)
        )
                   for key_node, value in zip(node.keys, node.values))
    if isinstance(node, ast.Call):
        if (_resolve(node.func, aliases) in {"vector2.Secret", "vector2.config.secret.Secret"}
                and _text(node.args[0] if node.args else _keywords(node).get("value"))):
            return True
        return any(keyword.arg and (
            _KEY.search(keyword.arg) and _text(keyword.value)
            or keyword.arg == "tokens" and isinstance(keyword.value, ast.Dict)
            and any(_text(key) for key in keyword.value.keys)
        ) for keyword in node.keywords)
    return False


def _weak(key: str, value: ast.AST | None) -> bool:
    if key == "algorithms" and isinstance(value, (ast.List, ast.Tuple, ast.Set)):
        return not value.elts or any(_weak("algorithm", item) for item in value.elts)
    if isinstance(text := _literal(value), str):
        if key in {"algorithm", "algorithms"}:
            return text.lower() in {"none", "hs256", "hs384", "hs512"}
        if key in {"issuer", "jwks_uri"}:
            return text.startswith("http://")
        if key == "tls":
            return text == "off"
    return ((key in _TLS_SWITCHES or key == "ssl") and _literal(value) is False
            or _name(value).rsplit(".", 1)[-1] in _WEAK_TLS)


def _calls(call: ast.Call, aliases: dict[str, str], clients: set[str]) -> Iterator[str]:
    name = _resolve(call.func, aliases)
    options = _keywords(call)
    args = call.args
    family, _, method = name.rpartition(".")
    if method in {"sql", "admin_sql", "execute", "executemany", "fetch", "fetchrow", "fetchval"}:
        sql = args[0] if args else options.get("query", options.get("sql"))
        if _assembled(sql) and not _sql_parts(sql):
            yield "SEC001"
    if (name == "ssl._create_unverified_context" or any(_weak(key or "", value) for key, value in options.items())
            or name == "ssl.SSLContext" and any(_weak("", value) for value in args)):
        yield "SEC004"
    if method in _HTTP and (family in {"requests", "httpx", "aiohttp", "urllib.request"} or family in clients):
        index = 1 if method in {"request", "stream"} else 0
        address = options.get("url", args[index] if len(args) > index else None)
        if address is not None and not isinstance(_literal(address), str):
            yield "SEC005"


def _toml_lines(source: str):
    """Yield line number, visible syntax and actual comment for valid TOML."""
    quote = ""
    for number, line in enumerate(source.splitlines(), 1):
        index = 0
        continued = bool(quote)
        while index < len(line):
            char = line[index]
            if quote:
                if line.startswith(quote, index):
                    index += len(quote)
                    quote = ""
                    continue
                if char == "\\" and quote.startswith('"'):
                    index += 2
                    continue
            elif char in "\"'":
                quote = char * 3 if line.startswith(char * 3, index) else char
                index += len(quote)
                continue
            elif char == "#":
                break
            index += 1
        visible = line[:index].strip()
        yield number, "" if continued else visible, line[index:] if not quote else "", bool(visible)


def _config(source: str):
    parsed = tomllib.loads(source)
    comments = []
    positions = {(): 1}
    table = ()
    for line, text, comment, inline in _toml_lines(source):
        if comment:
            comments.append((line, comment, inline))
        if text.startswith("[") and text.endswith("]"):
            table = _dotted(text.strip("[]"))
            positions[table] = line
        elif "=" in text:
            positions[table + _dotted(text.split("=", 1)[0])] = line
    findings = []
    pending = [((), parsed, 1)]
    while pending:
        keys, value, line = pending.pop()
        line = positions.get(keys, line)
        if isinstance(value, dict):
            pending.extend(((*keys, key), child, line) for key, child in value.items())
        elif isinstance(value, list):
            pending.extend((keys, child, line) for child in value)
            if keys[-2:] == ("auth", "algorithms") and (not value or any(item not in ("RS256", "ES256") for item in value)):
                findings.append((line, "SEC004"))
        elif isinstance(value, str) and value and (_KEY.search(keys[-1]) or _CREDENTIAL.search(value)):
            findings.append((line, "SEC002"))
        elif (keys[-2:] == ("database", "tls") and value == "off"
              or keys[-2:] in {("auth", "issuer"), ("auth", "jwks_uri")}
              and isinstance(value, str) and not value.startswith("https://")):
            findings.append((line, "SEC004"))
    return findings, comments


def _dotted(text: str) -> tuple[str, ...]:
    return tuple(part.strip().strip("\"'") for part in text.split("."))
