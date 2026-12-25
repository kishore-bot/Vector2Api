"""Offline release checks for published HTTP contracts and migration history."""

import json
import math
import os
import re
import stat
from pathlib import Path

from vector2.devtools.guard import task as guard_task
from vector2.devtools.mcp import project as mcp_project
from vector2.core.errors import CliError

_MAX_BYTES = 8 * 1024 * 1024
_MAX_NODES = 400_000
_MAX_DEPTH = 96
_MAX_CANONICAL_BYTES = 32 * 1024 * 1024
_LIMIT_FIELDS = {
    "bodyBytes", "headerBytes", "queryBytes", "requestDeadlineSeconds",
    "writeTimeoutSeconds", "tenantInFlight", "tenantRequestsPerSecond", "tenantBurst",
}
_METHODS = ("get", "put", "post", "delete", "options", "head", "patch", "trace", "query")
_COMMON_DOCS = {"description", "summary", "externalDocs"}
_DOCS = {
    "operation": _COMMON_DOCS | {"tags"},
    "schema": _COMMON_DOCS | {"title", "example", "examples", "$comment"},
    "parameter": _COMMON_DOCS | {"example", "examples"},
    "media": {"example", "examples"},
    "response": _COMMON_DOCS,
    "body": _COMMON_DOCS,
    "scheme": _COMMON_DOCS | {"bearerFormat"},
    "server": {"description"},
    "server_variable": {"description"},
}
_CHILDREN = {
    "operation": {
        "parameters": "list:parameter", "responses": "map:response",
        "requestBody": "body", "servers": "list:server",
    },
    "parameter": {"schema": "schema", "content": "map:media"},
    "body": {"content": "map:media"},
    "response": {"content": "map:media", "headers": "map:parameter"},
    "media": {"schema": "schema", "x-vector-item-schema": "schema"},
    "server": {"variables": "map:server_variable"},
    "schema": {
        **dict.fromkeys(
            ("properties", "patternProperties", "dependentSchemas", "$defs", "definitions"), "map:schema"
        ),
        **dict.fromkeys(
            ("items", "additionalProperties", "unevaluatedProperties", "unevaluatedItems",
             "propertyNames", "contains", "not", "if", "then", "else", "contentSchema"), "schema"
        ),
        **dict.fromkeys(("allOf", "anyOf", "oneOf", "prefixItems"), "list:schema"),
    },
}
_COMPONENTS = {
    "schemas": "schema", "securitySchemes": "scheme", "parameters": "parameter",
    "headers": "parameter", "responses": "response", "requestBodies": "body",
}
_REF_ROLES = {role: group for group, role in _COMPONENTS.items()} | {"parameter": "parameters"}


def _validate_tree(value):
    budget = _MAX_NODES
    string_budget = _MAX_BYTES

    def visit(node, depth):
        nonlocal budget, string_budget
        budget -= 1
        if depth > _MAX_DEPTH or budget < 0:
            raise ValueError
        if isinstance(node, dict):
            for key, child in node.items():
                if not isinstance(key, str):
                    raise ValueError
                visit(key, depth + 1)
                visit(child, depth + 1)
        elif isinstance(node, list):
            for child in node:
                visit(child, depth + 1)
        elif isinstance(node, str):
            string_budget -= len(node.encode("utf-8"))
            if string_budget < 0:
                raise ValueError
        elif type(node) is int:
            if node.bit_length() > 1024:
                raise ValueError
        elif type(node) is float:
            if not math.isfinite(node):
                raise ValueError
        elif node is not None and type(node) is not bool:
            raise ValueError

    visit(value, 0)


def _read_baseline(path):
    expected = path.lstat()
    if (not mcp_project._ordinary(expected) or not stat.S_ISREG(expected.st_mode)
            or expected.st_nlink != 1 or expected.st_size > _MAX_BYTES):
        raise ValueError
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    flags |= getattr(os, "O_BINARY", 0)
    with os.fdopen(os.open(path, flags), "rb") as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or not os.path.samestat(info, expected):
            raise ValueError
        raw = stream.read(_MAX_BYTES + 1)
    if len(raw) > _MAX_BYTES:
        raise ValueError
    return json.loads(raw.decode("utf-8"), object_pairs_hook=guard_task._unique_object)


def _object(value):
    if not isinstance(value, dict):
        raise ValueError
    return value


def _ref(value, role):
    if not isinstance(value, str):
        raise ValueError
    parts = value.split("/")
    if len(parts) != 4 or parts[:2] != ["#", "components"]:
        raise ValueError
    group, name = parts[2:]
    if ((group != _REF_ROLES.get(role) and (role, group) != ("parameter", "headers"))
            or not name or re.search(r"~(?![01])", name)):
        raise ValueError
    return group, name.replace("~1", "/").replace("~0", "~")


def _clean(value, role, refs):
    if role.startswith("map:"):
        return {key: _clean(item, role[4:], refs) for key, item in _object(value).items()}
    if role.startswith("list:"):
        if not isinstance(value, list):
            raise ValueError
        return [_clean(item, role[5:], refs) for item in value]
    if role == "schema" and type(value) is bool:
        return value

    result = {}
    children = _CHILDREN.get(role, {})
    for key, item in _object(value).items():
        if key in _DOCS.get(role, ()):
            continue
        if key == "$ref":
            refs.add(_ref(item, role))
        if role == "schema" and key in {"$id", "$anchor", "$dynamicRef", "$dynamicAnchor", "$schema"}:
            raise ValueError
        result[key] = _clean(item, children[key], refs) if key in children else item
    return result


def _security(value, refs):
    if not isinstance(value, list):
        raise ValueError
    for requirement in value:
        for scheme, scopes in _object(requirement).items():
            if not isinstance(scopes, list) or any(not isinstance(scope, str) for scope in scopes):
                raise ValueError
            refs.add(("securitySchemes", scheme))
    return value


def _frozen(value):
    # Canonical JSON distinguishes booleans from numbers and ignores mapping order.
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False)


def _contract(doc):
    _validate_tree(doc)
    _object(doc)
    if doc.get("openapi") not in ("3.1.0", "3.2.0") or _object(doc.get("info")).get("title") != "Vector2API":
        raise ValueError
    limits = _object(doc.get("x-vector-limits"))
    if not _LIMIT_FIELDS <= limits.keys() or any(
        value is not None and type(value) not in (int, float) for value in limits.values()
    ):
        raise ValueError
    if "jsonSchemaDialect" in doc and doc["jsonSchemaDialect"] != "https://spec.openapis.org/oas/3.1/dialect/base":
        raise ValueError
    components = _object(doc.get("components"))
    root_refs = set()
    security = _security(doc.get("security", []), root_refs)
    servers = _clean(doc.get("servers", []), "list:server", set())
    servers_size = len(_frozen(servers))
    security_size = len(_frozen(security))
    budget = _MAX_CANONICAL_BYTES
    operations, refs, names = {}, {}, set()
    for path, entry in _object(doc.get("paths")).items():
        if not path.startswith("/") or not entry or (
            _object(entry).keys() - {*_METHODS, "description", "summary", "parameters", "servers"}
        ):
            raise ValueError
        methods = [method for method in _METHODS if method in entry]
        if not methods:
            raise ValueError
        path_refs = set()
        parameters = _clean(entry.get("parameters", []), "list:parameter", path_refs)
        path_servers = _clean(entry["servers"], "list:server", set()) if "servers" in entry else servers
        path_servers_size = len(_frozen(path_servers)) if "servers" in entry else servers_size
        parameters_size = len(_frozen(parameters))
        for method in methods:
            operation = _object(entry[method])
            name = operation.get("operationId")
            responses = _object(operation.get("responses"))
            if (not isinstance(name, str) or not name or name in names or "200" not in responses
                    or any(re.fullmatch(r"default|[1-5][0-9]{2}", key) is None for key in responses)):
                raise ValueError
            names.add(name)
            # Charge inherited data before copying it into each operation's contract.
            inherited = parameters_size
            if "security" not in operation:
                inherited += security_size
            if "servers" not in operation:
                inherited += path_servers_size
            if budget < inherited:
                raise ValueError
            children = set()
            effective = operation | {
                "security": _security(operation["security"], children) if "security" in operation else security,
                "servers": operation.get("servers", path_servers),
            }
            if "security" not in operation:
                children.update(root_refs)
            children.update(path_refs)
            cleaned = _clean(effective, "operation", children)
            contract = _frozen([parameters, cleaned])
            budget -= len(contract)
            if budget < 0:
                raise ValueError
            operations[path, method] = (contract, tuple(sorted(children)))

    pending = {ref for _, children in operations.values() for ref in children} | root_refs
    while pending:
        ref = pending.pop()
        group, name = ref
        children = set()
        target = _object(components.get(group))[name]
        if group == "securitySchemes":
            scheme = _object(target)
            if "$ref" not in scheme and not isinstance(scheme.get("type"), str):
                raise ValueError
        refs[ref] = (_frozen(_clean(target, _COMPONENTS[group], children)), tuple(sorted(children)))
        pending.update(children - refs.keys())
    return _frozen(limits), operations, refs


def _validated(doc, source):
    try:
        return _contract(doc)
    except (KeyError, ValueError, RecursionError):
        raise CliError(f"R230: Use a valid Vector OpenAPI 3.1 or 3.2 export for the {source} contract.") from None


def _change_area(before, after):
    old_parameters, old_operation = json.loads(before)
    parameters, operation = json.loads(after)
    if _frozen(old_parameters) != _frozen(parameters):
        return "path parameters"
    sections = {
        "operationId": "operation identifier", "parameters": "request parameters",
        "requestBody": "request body", "responses": "responses", "security": "security requirements",
        "servers": "servers", "x-vector-permission": "permission",
        "x-vector-unit-in-flight": "concurrency limit",
    }
    for key, section in sections.items():
        if ((key in old_operation) != (key in operation)
                or _frozen(old_operation.get(key)) != _frozen(operation.get(key))):
            return section
    return "contract metadata"


def require_compatible(baseline: Path, current: dict) -> None:
    """Require the previous Vector release's published HTTP operations to remain stable."""
    try:
        previous = _read_baseline(baseline)
    except OSError:
        raise CliError("R230: Provide a readable previous Vector OpenAPI export.") from None
    except (ValueError, RecursionError):
        raise CliError("R230: Provide a valid previous Vector OpenAPI JSON file within 8 MiB.") from None
    old_limits, published, old_refs = _validated(previous, "previous")
    limits, operations, refs = _validated(current, "current")
    if published and old_limits != limits:
        raise CliError("R231: Global HTTP limits changed. Preserve the previous release's limits.")
    visited = set()
    for index, (key, (contract, children)) in enumerate(sorted(published.items()), 1):
        operation = f"Published operation {index} ({key[1].upper()})"
        if key not in operations:
            raise CliError(f"R231: {operation} was removed. Restore its previous method and path.")
        if operations[key][0] != contract:
            section = _change_area(contract, operations[key][0])
            raise CliError(f"R231: {operation} changed its {section}. Preserve the previous definition.")
        pending = list(children)
        while pending:
            ref = pending.pop()
            if ref in visited:
                continue
            visited.add(ref)
            if old_refs[ref] != refs.get(ref):
                kind = "security scheme" if ref[0] == "securitySchemes" else "contract component"
                raise CliError(f"R231: {operation} has a changed {kind}. Preserve the previous definition.")
            pending.extend(old_refs[ref][1])


def check_migrations(root: Path, approved: set[str]) -> None:
    """Check all migration snapshots and recognize exact approved destructive revisions."""
    if len(approved) > 1000 or any(
        not isinstance(item, str) or re.fullmatch(r"[0-9a-f]{64}", item) is None for item in approved
    ):
        raise CliError("R220: Supply full lowercase revision checksums for migration approvals.")
    codes = set()
    guard_task._migrations(root, codes, approved_destructive=approved)
    if "G220" in codes:
        raise CliError(f"R220: {guard_task.MESSAGES['G220']}")
    if "G221" in codes:
        raise CliError("R221: Preserve the idempotency schema and approve each destructive migration revision.")
