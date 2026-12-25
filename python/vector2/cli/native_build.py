"""`vector build --native`: the manifest that `vector2-server` serves without Python.

The engine already answers pages (`query(...).page(n)` in a unit) and rows by
their key (`query(...).get()`, `.create()`, `.update()`, `.delete()`) in Rust. In
the Python-hosted server the interpreter is still loaded for them. This
command writes what the Rust server needs to answer them alone: the listen
and TLS settings, limits, auth, the database (the name of its password in the
vault, never the value), and every route, with the fixed answer of
`/openapi.json` when it is on. A route that needs Python is listed with the reason, and so are the other parts of the app that run Python. The
server refuses to start with any of them unless `--allow-partial` is given,
and then answers those routes with 501.

The file is one header line, `vector2-native 3 sha256:<hex>`, and then JSON.
The digest covers the exact bytes of the JSON.
"""

import argparse
import dataclasses
import hashlib
import inspect
import json
import math
import os
import sys
import tempfile
from pathlib import Path
from typing import Any

from vector2 import _native
from vector2.web.settings import security_headers
from vector2.config.private import private_folder
from vector2.config.settings import FLAVOR_VARIABLE, FLAVORS
from vector2.core.errors import CliError
from vector2.core.lifecycle import ON_START, ON_STOP
from vector2.core.types import Shape

FORMAT = "vector2-native"
VERSION = 3
MANIFEST = Path(".vector") / "native" / "app.manifest"

_LIMITS = (
    "max_connections", "tcp_connections", "tcp_connections_per_address", "max_streams_per_connection",
    "max_inflight", "max_memory", "tenant_inflight",
    "tenant_rate", "tenant_burst", "max_header_bytes", "max_body_bytes", "handshake_timeout",
    "idle_timeout", "request_deadline", "write_timeout", "drain",
)
_OIDC = (
    "issuer", "audience", "algorithms", "jwks_uri", "ca", "clock_skew", "refresh_interval", "max_age",
    "tenant_claim", "user_claim", "permissions_claim",
)


def register(subparsers: Any) -> None:
    build = subparsers.add_parser("build", help="Write what runs without Python (--native: for vector2-server)")
    build.add_argument("target", nargs="?", default="app.py")
    build.add_argument("--native", action="store_true", required=True,
                       help="write .vector/native/app.manifest for vector2-server")
    build.add_argument("--flavor", choices=FLAVORS, default="release")
    build.add_argument("--output", type=Path, metavar="PATH", help=f"instead of {MANIFEST}")


def command(args: argparse.Namespace) -> int:
    from vector2.api.load import folder_of, load_app
    from vector2.devtools.checks.structure import warnings_of
    from vector2.config.rules import enforce

    os.environ[FLAVOR_VARIABLE] = args.flavor
    app = load_app(args.target)
    # The rules of the flavor, as `vector run` checks them: what it refuses is not exported either.
    for warning in enforce(app._config):
        print(warning, file=sys.stderr)
    for finding in warnings_of(folder_of(args.target)):
        print(finding, file=sys.stderr)
    manifest = build_manifest(app, args.target)
    # Paths in the manifest are relative to the folder of vector.toml, so it goes there.
    destination = args.output if args.output is not None else app._config.folder / MANIFEST
    write_manifest(manifest, destination)
    native = sum(_native_route(route) for route in manifest["routes"])
    print(f"wrote  {destination}: {native} of {len(manifest['routes'])} routes run without Python")
    for line in not_native(manifest):
        print(f"needs Python: {line}")
    for line in manifest["warnings"]:
        print(f"note: {line}")
    if not_native(manifest):
        print("vector2-server refuses this app unless it is started with --allow-partial. "
              "Those parts then answer 501")
    return 0


def not_native(manifest: dict) -> list[str]:
    """The routes and parts that need Python, as `vector2-server` lists them."""
    routes = [f"{r['method']} {r['path']} ({r['name']}): {r['reason']}"
              for r in manifest["routes"] if not _native_route(r)]
    return routes + [f"{m['part']}: {m['reason']}" for m in manifest["missing"]]


def _native_route(route: dict) -> bool:
    return route["page"] is not None or route["row"] is not None or route["fixed"] is not None


def render(manifest: dict) -> bytes:
    body = json.dumps(manifest, ensure_ascii=False, allow_nan=False, sort_keys=True, indent=1).encode("utf-8") + b"\n"
    return f"{FORMAT} {VERSION} sha256:{hashlib.sha256(body).hexdigest()}\n".encode("ascii") + body


def write_manifest(manifest: dict, destination: Path) -> None:
    content = render(manifest)
    if destination.is_symlink() or (destination.exists() and not destination.is_file()):
        raise CliError("Choose a manifest path that is a regular file.")
    try:
        if destination.parent.name == "native" and destination.parent.parent.name == ".vector":
            # The folder of keys and certificates: only for this user, and never seen by Git.
            private_folder(destination.parent.parent.parent, "native")
        destination.parent.mkdir(parents=True, exist_ok=True)
        fd, name = tempfile.mkstemp(dir=destination.parent, prefix=".vector-native-")
        staged = Path(name)
        try:
            with os.fdopen(fd, "wb") as file:
                file.write(content)
            os.replace(staged, destination)
        finally:
            staged.unlink(missing_ok=True)
    except OSError as error:
        raise CliError(f"cannot write {destination}: {error.strerror}") from error


def build_manifest(app: Any, target: str) -> dict:
    config = app._config
    graph = app._graph
    if graph.policy is not None and graph.policy.strict:
        # The file could not say what a role allows, and a server without roles would refuse or allow the wrong callers.
        raise CliError("vector2-server has no roles or rules yet, and this app has an Access. Serve it with vector run")
    server = config.server
    missing: list[dict] = []
    warnings: list[str] = []
    for name, on in (("grpc", server.grpc), ("graphql", server.graphql),
                     ("websocket_origins", server.websocket_origins is not None),
                     ("webtransport_port", server.webtransport_port is not None)):
        if on:
            missing.append({"part": f"[server] {name}", "reason": "vector2-server does not serve this protocol"})
    if graph.jobs:
        missing.append({"part": "jobs", "reason": f"{len(graph.jobs)} jobs, event listeners and relays run in Python"})
    hooks = [f"{cls.__name__}.{name}" for cls in graph.units for name, member in vars(cls).items()
             if getattr(member, ON_START, None) is not None or getattr(member, ON_STOP, None) is not None]
    if hooks:
        missing.append({"part": "start and stop hooks", "reason": f"{', '.join(hooks)} run in Python"})
    if server.workers > 1:
        warnings.append(f"[server] workers = {server.workers}: vector2-server is one process")
    if config.pulse.enabled:
        warnings.append("[pulse] is on: vector2-server records no Pulse traces")
    routes = [_route(operation) for operation in app._routes()]
    database = None
    # A fixed answer needs no database.
    if any(route["page"] is not None or route["row"] is not None for route in routes):
        database = _database(app, warnings)
    return {
        "app": str(target),
        "flavor": config.flavor,
        "server": {"host": server.host, "port": server.port, "cert": server.cert, "key": server.key,
                   "http_tcp": server.http_tcp,
                   **({"problem_details": True} if server.errors == "problem" else {}),
                   **_edge(app, config.flavor)},
        "limits": {name: getattr(app._limits, name) for name in _LIMITS},
        "auth": _auth(app),
        "database": database,
        "routes": routes,
        "missing": missing,
        "warnings": warnings,
    }


def _auth(app: Any) -> dict | None:
    settings = app._config.auth
    if settings is not None:
        return {"kind": "oidc", **{name: getattr(settings, name) for name in _OIDC}}
    if not app._tokens:
        return None
    rate_subjects = any(op.rate is not None for op in app._operations if op.native)
    # Only a digest: the file must not hand out a token.
    return {"kind": "tokens", "tokens": [
        {"sha256": hashlib.sha256(token.encode("utf-8")).hexdigest(), "tenant": caller.tenant,
         "permissions": list(caller.permissions),
         **({"rate_subject": caller._rate_subject} if rate_subjects and caller.user_id else {})}
        for token, caller in app._tokens.items()
    ]}


def _database(app: Any, warnings: list[str]) -> dict:
    config, graph = app._config, app._graph
    node = graph.pages_db
    built_in = getattr(getattr(node, "source", None), "__qualname__", "").startswith("Graph._database.")
    settings = config.database
    if node is None or not built_in or settings is None:
        name = node.name if node is not None else "nothing"
        raise CliError(f"Pages run in the engine with the database of [database], but {name} provides Db here.")
    if settings.kind != "postgres":
        raise CliError(f'Pages need PostgreSQL, not kind = "{settings.kind}".')
    password = None
    if settings.password is not None:
        if config._vault is None:
            raise CliError(
                "The database password is written in the config. vector2-server reads it from the vault: "
                "keep the app in a folder with vector.toml and use `vector secrets set database.password`."
            )
        password = "database.password"
    if settings.replicas:
        warnings.append("[database] replicas: vector2-server reads pages from the primary")
    return {
        "host": settings.host, "port": settings.port, "name": settings.name, "user": settings.user,
        "password": password, "tls": settings.tls != "off", "ca": settings.ca, "pool": settings.pool,
        "wait": settings.wait, "statement_timeout": settings.statement_timeout,
    }


def _edge(app: Any, flavor: str) -> dict:
    """The headers of every answer and the trusted proxies, when there are any."""
    out: dict[str, Any] = {}
    if headers := security_headers(app.web.security, flavor):
        out["headers"] = [list(pair) for pair in headers]
    if app.web.proxy.trusted:
        out["proxies"] = [app.web.proxy.trusted, app.web.proxy.header]
    return out


def _route(operation: Any) -> dict:
    route = {
        "name": operation.name, "method": operation.method, "path": operation.path, "public": operation.public,
        "allow": operation.allow, "essential": operation.essential,
        "gate": list(operation.gate) if operation.gate is not None else None,
        "page": None, "row": None, "fixed": None, "reason": None,
    }
    if operation.rate_spec is not None:
        route["rate"] = operation.rate_spec
    if operation.adaptive_spec is not None:
        route["adaptive"] = operation.adaptive_spec
    if operation.etag:
        route["etag"] = True
    if (fixed := operation.fixed) is not None:
        headers, body = fixed
        route["fixed"] = {"headers": [list(header) for header in headers], "body": body.decode("utf-8")}
        return route
    if (row := operation.row) is not None:
        route["row"] = {
            "kind": row.kind,
            "key": {"name": row.key.name, "shape": shape_json(row.key.shape)},
            "statement": row.statement,
            "params": [_source(source) for source in row.params],
            "shown": [{"name": field.name, "shape": shape_json(field.shape)} for field in row.shown],
            "missing": row.missing,
            "tenant": row.tenant,
            "body": shape_json(row.body) if row.body is not None else None,
            "query": [{"name": f.name, "shape": shape_json(f.shape), "optional": False} for f in row.query],
            "defaults": [_fixed(value) for value in row.defaults],
            "version_at": row.version_at,
            "exists": row.exists,
            "exists_params": [_source(source) for source in row.exists_params],
            "refs": [list(ref) for ref in row.refs],
            "rules": [list(rule) for rule in row.rules],
            "taken": row.taken,
            "stale": row.stale,
            "in_use": row.in_use,
            "timeout": float(row.timeout),
        }
        return route
    plan = operation.page
    if plan is None:
        kind = "a stream" if operation.streams else "a @raw route" if operation.raw else "it"
        route["reason"] = f"{kind} runs a Python handler"
        return route
    tenant_at = set(plan.tenant_at)
    route["page"] = {
        "query": [{"name": p.name, "shape": shape_json(p.shape), "optional": p.optional}
                  for p in operation.query_params],
        "statements": list(plan.statements),
        "values": [["tenant"] if i in tenant_at else _fixed(value) for i, value in enumerate(plan.values)],
        "filters": plan.filters,
        "size": plan.size,
        "shown": [{"name": field.name, "shape": shape_json(field.shape)} for field in plan.shown],
        "cursor": [[at, shape_json(shape)] for at, shape in plan.cursor],
        "replica": plan.replica,
    }
    return route


def _source(source: tuple) -> list:
    """Where a `$n` of a row route comes from, as `source` in `v2-server/src/row.rs` reads it."""
    if source[0] == "fixed":
        return ["fixed", _fixed(source[1])]
    return list(source)


def shape_json(shape: Shape) -> dict:
    """A shape as `compile` in `v2-python/src/schema.rs` reads it."""
    kind = shape.kind
    out: dict[str, Any] = {"kind": kind, "nullable": bool(shape.nullable)}
    if kind in ("int", "str", "secret", "list"):
        out["min"], out["max"] = int(shape.min), int(shape.max)
        if shape.format:
            out["format"], out["schemes"] = shape.format, list(shape.schemes)
        if shape.pattern:
            out["pattern"] = shape.pattern
    elif kind == "float":
        # JSON has no infinity: an open end is null.
        out["min"], out["max"] = (None if math.isinf(v) else repr(float(v)) for v in (shape.min, shape.max))
    elif kind == "choice":
        out["members"] = list(shape.build)
    if kind == "list":
        out["item"] = shape_json(shape.item)
    elif kind == "union":
        out["members"] = [shape_json(member) for member in shape.members]
    elif kind == "object":
        out["fields"] = [
            {"name": field.name, "shape": shape_json(field.shape), "required": bool(field.required),
             "default": None if field.required else _default(shape.build, field.name)}
            for field in shape.fields
        ]
    return out


def _default(cls: Any, name: str) -> str | None:
    """The default as the JSON text that the engine writes, like `default_json` in Rust."""
    if cls is dict or not dataclasses.is_dataclass(cls):
        return None
    for field in dataclasses.fields(cls):
        if field.name != name:
            continue
        if field.default is not dataclasses.MISSING:
            value = field.default
        elif field.default_factory is not dataclasses.MISSING:
            value = field.default_factory()
        else:
            return None
        try:
            return str(_native.encode(value))
        except (TypeError, ValueError):
            return None
    return None


def _fixed(value: Any) -> list:
    if type(value) in (list, tuple):
        return ["list", [_single(item) for item in value]]
    return _single(value)


def _single(value: Any) -> list:
    """Tagged like `param` in `v2-python/src/database.rs`: exact types first, then the simple form."""
    if type(value) is str:
        return ["text", value]
    if value is None:
        return ["null"]
    if type(value) is bool:
        return ["bool", value]
    if type(value) is int:
        if not -(2**63) <= value < 2**63:
            raise CliError("an int for the database has at most 64 bits. Use a Decimal")
        return ["int", value]
    if type(value) is float:
        if not math.isfinite(value):
            raise CliError("the database takes no NaN or infinity")
        # As text, which Rust reads back to the same bits.
        return ["float", repr(value)]
    if inspect.isclass(value) or dataclasses.is_dataclass(value):
        raise CliError(f"a {type(value).__name__} is not a single value, so it cannot go into a statement")
    simple = json.loads(str(_native.encode(value)))
    if isinstance(simple, (dict, list)):
        raise CliError(f"a {type(value).__name__} is not a single value, so it cannot go into a statement")
    return _single(simple)
