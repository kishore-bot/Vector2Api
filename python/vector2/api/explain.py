"""Describes how an app is wired, without starting it."""

import inspect
import os
from collections.abc import Callable

from vector2.api.app import App
from vector2.config.settings import FILE, section_of
from vector2.core import versions
from vector2.core.errors import CliError
from vector2.core.graph import CALLER, Graph, Node
from vector2.core.plan import Operation
from vector2.core.types import hints, type_name
from vector2.core.unit import CONTRACT_MARK


def explain(app: App) -> str:
    """Describe `app` from its graph and its compiled operations."""
    graph = app._graph
    units = len(graph.units)
    routes = len(app._operations)
    head = (
        f"{units} unit{'s' if units != 1 else ''}, "
        f"{routes} route{'s' if routes != 1 else ''}, "
        f"{len(graph.providers)} provided"
    )
    sections = [head]
    for heading, lines in (
        ("UNITS", _unit_section(graph, app._operations)),
        ("CACHED METHODS", [f"  {name}  TTL {method.ttl:g}s  tags {', '.join(method.tags) or 'none'}"
                            for name, method in sorted(graph.cached_methods.items())]),
        ("VERSIONS", _version_lines(graph)),
        ("EVENTS", _event_section(graph)),
        ("TRANSPORTS", [f"  {name}" for name in _transports(app)]),
        ("NATIVE EXTENSIONS", ["  Trusted ABI 1.0"] if _native_extensions(app) else []),
        ("AGENTS", _agent_lines(app)),
        ("RETRIEVAL", ["  Tenant-scoped PostgreSQL pgvector"] if _retrieval(app) else []),
        ("EXPORTS", [_exports(app._operations)] if routes else []),
        ("PROVIDED", _provider_section(graph)),
        ("START ORDER", _start_order_section(graph)),
    ):
        if lines:
            sections.append(f"{heading}\n" + "\n".join(lines))
    return "\n\n".join(sections)


def _transports(app: App) -> list[str]:
    settings = app._config.server
    return [name for name, enabled in (
        ("HTTP/2", settings.http_tcp),
        ("HTTP/1.1", settings.http_tcp),
        ("gRPC", settings.grpc),
        ("GraphQL", settings.graphql),
        ("WebSocket", settings.websocket_origins is not None),
        ("WebTransport", settings.webtransport_port is not None),
        ("SSE", any(operation.streams for operation in app._operations)),
    ) if enabled]


def _native_extensions(app: App) -> bool:
    from vector2._native import NativeExtension

    return app._graph.provider_of(NativeExtension) is not None


def _agent_capabilities(app: App) -> bool:
    from vector2.api.openapi import _handler

    for operation in app._operations:
        if operation.streams:
            function = _handler(app, operation)
            if "agent_flow" in getattr(getattr(function, "__code__", None), "co_names", ()):
                return True
    return False


def _agent_lines(app: App) -> list[str]:
    lines = ["  Streaming handlers and opt-in MCP app tools"] if _agent_capabilities(app) else []
    if _model_gateway(app):
        lines.append("  Model gateway with PostgreSQL usage and quotas")
    return lines


def _model_gateway(app: App) -> bool:
    from vector2.ai.gateway import AI

    return app._graph.provider_of(AI) is not None


def _retrieval(app: App) -> bool:
    from vector2.rag import Rag

    return app._graph.provider_of(Rag) is not None


def _event_section(graph: Graph) -> list[str]:
    if not (events := graph.events):
        return []
    return [f"  {unit} publishes {event}" for unit, names in sorted(events.publishers.items())
            for event in sorted(names)] + [f"  {job.removeprefix('Event.')} listens to {event}"
                                          for job, event in sorted(events.listeners.items())]


def _unit_section(graph: Graph, operations: list[Operation]) -> list[str]:
    lines = []
    by_unit: dict[str, list] = {}
    for operation in operations:
        by_unit.setdefault(operation.name.rsplit(".", 1)[0], []).append(operation)
    for cls, unit in graph.units.items():
        lines.append(_unit_header(unit))
        for name, needed in unit.needs.items():
            lines.append(f"  {name}: {needed.provides.__name__}  from {_provider_name(needed)}")
        lines.extend(
            f"  offers {_signature(method)}"
            for method in graph.contracts[cls].values()
            if hasattr(method, CONTRACT_MARK)
        )
        lines.extend(_route_lines(by_unit.get(unit.name, [])))
        lines.extend(f"  job {name.rsplit('.', 1)[-1]}({', '.join(job.parameters)})"
                     for name, job in sorted(graph.jobs.items()) if name.rsplit(".", 1)[0] == unit.name)
        if unit.used_by:
            lines.append(f"  used by {', '.join(unit.used_by)}")
    return lines


def _signature(method: Callable) -> str:
    types = {name: type_name(hint) for name, hint in hints(method, method.__qualname__).items()}
    result = types.pop("return")
    return f"{method.__name__}({', '.join(f'{n}: {t}' for n, t in types.items())}) -> {result}"


def _unit_header(unit: Node) -> str:
    place = _place(unit.source)
    return f"{unit.name}  {place}" if place else unit.name


def _version_lines(graph: Graph) -> list[str]:
    lines = []
    for row in versions.describe(graph.units):
        text = f"  {row['path']}  unit {row['unit']}"
        if row["deprecated"]:
            text += f"  deprecated {row['deprecated']}"
        if row["sunset"]:
            text += f"  sunset {row['sunset']}"
        lines.append(text)
    return lines


def _exports(operations: list[Operation]) -> str:
    if any(operation.method == "QUERY" for operation in operations):
        return "  OpenAPI 3.2, Postman 2.1 and Bruno"
    return "  OpenAPI 3.1, Postman 2.1 and Bruno"


def _route_lines(operations: list[Operation]) -> list[str]:
    if not operations:
        return []
    methods = [operation.method for operation in operations]
    paths = [operation.path for operation in operations]
    handlers = [operation.name.rsplit(".", 1)[-1] for operation in operations]
    mw = max(len(method) for method in methods)
    pw = max(len(path) for path in paths)
    hw = max(len(handler) for handler in handlers)
    lines = []
    for operation, method, path, handler in zip(operations, methods, paths, handlers, strict=True):
        columns = f"{method:{mw}}  {path:{pw}}  {handler:{hw}}"
        extras = []
        if operation.path_params:
            extras.append("path: " + ", ".join(param.name for param in operation.path_params))
        if operation.query_params:
            parts = [
                param.name + "?" if param.optional else param.name
                for param in operation.query_params
            ]
            extras.append("query: " + ", ".join(parts))
        if operation.body is not None:
            extras.append("body")
        for param, needed in operation.needs.items():
            extras.append(
                f"injected: {param}: {needed.provides.__name__} from {_provider_name(needed)}"
            )
        if operation.native:
            extras.append("native")
        if operation.streams:
            extras.append("stream")
        if operation.essential:
            extras.append("essential")
        if operation.public:
            extras.append("public")
        lines.append(("  " + "  ".join([columns, *extras])).rstrip())
    return lines


def _provider_section(graph: Graph) -> list[str]:
    lines = []
    for node in graph.providers:
        if node.kind == "object":
            lines.append(f"{node.name}  object")
        elif node.kind == "settings":
            lines.append(f"{node.name}  {FILE} [{section_of(node.provides)}]")
        else:
            place = _place(node.source)
            lines.append(f"{node.name}  {place}" if place else node.name)
        lines.append(
            f"  gives {node.provides.__name__}, one "
            f"{'for the app' if node.scope == 'app' else 'per request'}"
            + (f", named {node.label!r}" if node.label else "")
            + (f", only in {', '.join(node.flavors)}" if node.flavors else "")
        )
        for name, needed in node.needs.items():
            lines.append(f"  {name}: {needed.provides.__name__}  from {_provider_name(needed)}")
        lines.append(f"  used by {', '.join(node.used_by) or 'nothing'}")
    return lines


def _start_order_section(graph: Graph) -> list[str]:
    started = [node for node in graph.order if node.scope == "app"]
    return [f"  {index}. {node.name}" for index, node in enumerate(started, 1)]


def _place(source: object) -> str | None:
    """`path:line` for `source`, or None when its source cannot be read."""
    try:
        file = inspect.getsourcefile(source)
        if file is None:
            return None
        first_line = inspect.getsourcelines(source)[1]
    except (OSError, TypeError):
        return None
    try:
        relative = os.path.relpath(file)
        if not relative.startswith(".."):
            file = relative
    except ValueError:
        pass
    return f"{file}:{first_line}"


def _provider_name(node: Node) -> str:
    return "the login" if node is CALLER else node.name


def operation_info(app: App, name: str) -> dict:
    """One operation's route, rules, middleware and access, as plain data.
    `vector explain <app> <operation> --json` prints this."""
    operation = next((o for o in app._operations if o.name == name), None)
    if operation is None:
        known = ", ".join(sorted(o.name for o in app._operations)) or "none"
        raise CliError(f"No operation named {name}. Operations of this app: {known}")
    cached = app._graph.cached_methods.get(name)
    if operation.public:
        access = "public"
    elif operation.allow:
        access = f"permission {operation.allow}"
        if (policy := app._graph.policy) is not None and (rules := policy.rules.get(operation.allow)):
            access += f", then {', '.join(rule.cls.__name__ for rule in rules)}"
    else:
        access = "known caller"
    return {
        "name": operation.name,
        "method": operation.method,
        "path": operation.path,
        "streams": operation.streams,
        "essential": operation.essential,
        "native_page": operation.page is not None,
        "native_row": operation.row.kind if operation.row is not None else None,
        "access": access,
        "rules": {name: {"value": value, "from": source} for name, value, source in operation.rules},
        "transaction": operation.isolation if operation.fresh and operation.transactional else None,
        "idempotent": operation.keyed,
        "middleware": list(operation.middleware),
        "cache": None if cached is None else {"ttl_seconds": cached.ttl, "tags": list(cached.tags)},
        "injected": {
            param: {"provides": node.provides.__name__, "from": _provider_name(node)}
            for param, node in operation.needs.items()
        },
        "mcp": operation.mcp,
    }


def app_info(app: App) -> dict:
    """The whole app as plain data: units with their file, and every operation with
    its route, access, parameters and the file and line of its method.
    `vector explain <app> --json` prints this. The version is 1."""
    from vector2.api.openapi import _handler

    units = [{"name": unit.name, "source": _place(unit.source)} for unit in app._graph.units.values()]
    operations = []
    for operation in app._operations:
        info = operation_info(app, operation.name)
        handler = _handler(app, operation)
        info["unit"] = operation.name.rsplit(".", 1)[0]
        info["source"] = _place(handler) if handler is not None else None
        info["params"] = {
            "path": [param.name for param in operation.path_params],
            "query": [{"name": param.name, "optional": param.optional} for param in operation.query_params],
            "body": operation.body is not None,
        }
        operations.append(info)
    return {"version": 1, "units": units, "operations": operations, "error_codes": error_codes()}


def error_codes() -> list[dict]:
    """The framework's error codes: the code a client gets, its HTTP status and what it means."""
    from vector2.core.errors import VectorError

    found: dict[str, dict] = {}
    pending = [VectorError]
    while pending:
        cls = pending.pop()
        pending.extend(cls.__subclasses__())
        if "code" in cls.__dict__ and cls.code not in found:
            meaning = (cls.__doc__ or "").strip().split("\n")[0]
            found[cls.code] = {"code": cls.code, "status": cls.status, "meaning": meaning}
    return sorted(found.values(), key=lambda item: (item["status"], item["code"]))


def render_operation(info: dict) -> str:
    """The text of `vector explain <app> <operation>`."""
    rows = [
        ("route", f"{info['method']} {info['path']}"),
        ("access", info["access"]),
        ("rules", _rules_text(info["rules"])),
        ("transaction", info["transaction"] or "none"),
        ("middleware", ", ".join(info["middleware"]) or "none"),
        ("cache", "none" if info["cache"] is None
         else f"TTL {info['cache']['ttl_seconds']:g}s  tags {', '.join(info['cache']['tags']) or 'none'}"),
        ("mcp", "on" if info["mcp"] else "off (mcp=False)"),
    ]
    flags = [label for label, on in (("stream", info["streams"]), ("essential", info["essential"]),
                                     ("native", info["native_page"]), ("idempotent", info["idempotent"])) if on]
    if flags:
        rows.append(("flags", ", ".join(flags)))
    for param, found in info["injected"].items():
        rows.append((f"injected {param}", f"{found['provides']}  from {found['from']}"))
    width = max(len(label) for label, _ in rows)
    lines = [info["name"]]
    lines.extend(f"  {label:<{width}}  {value}" for label, value in rows)
    return "\n".join(lines)


def _rules_text(rules: dict) -> str:
    if not rules:
        return "none"
    return ", ".join(f"{name}={found['value']!r} ({found['from']})" for name, found in rules.items())
