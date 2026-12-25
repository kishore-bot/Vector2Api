"""OpenAPI 3.1 from the compiled application contract. 3.2 when the app has a QUERY operation."""

import copy
import dataclasses
import inspect
import math
import re
import types
import typing
from collections import Counter
from collections.abc import AsyncGenerator, AsyncIterable, AsyncIterator
from typing import TYPE_CHECKING, Any

from vector2.core.errors import StartupError
from vector2.core import versions
from vector2.core.plan import Operation
from vector2.core.reply import answer_hint
from vector2.core.types import MAX_TEXT_BYTES, Shape, hints, shape_of
from vector2.data.db import KeyReused
from vector2.runtime.flow import Flow

if TYPE_CHECKING:
    from vector2.api.app import App


_JSON = "application/json"
_ERROR = {"$ref": "#/components/schemas/VectorError"}
_PROBLEM = "application/problem+json"
_BEARER = "bearerAuth"
_PATH_PART = re.compile(r"\{([^}]+)\}")
_COMMON_ERRORS = {
    "400": "E_VALIDATION",
    "408": "E_TIMEOUT",
    "500": "E_INTERNAL",
    "503": "E_OVERLOAD",
    "504": "E_DEADLINE",
}
_ERROR_SCHEMA = {
    "type": "object",
    "required": ["error"],
    "properties": {
        "error": {
            "type": "object",
            "required": ["code", "message"],
            "properties": {
                "code": {"type": "string"},
                "message": {"type": "string"},
                "fields": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["in", "field", "message"],
                        "properties": {
                            "in": {"type": "string"},
                            "field": {"type": "string"},
                            "message": {"type": "string"},
                        },
                    },
                },
            },
        },
    },
}
_PROBLEM_SCHEMA = {
    "type": "object",
    "required": ["type", "title", "status", "detail", "code"],
    "properties": {
        "type": {"type": "string", "format": "uri-reference"},
        "title": {"type": "string"},
        "status": {"type": "integer"},
        "detail": {"type": "string"},
        "code": {"type": "string"},
        "fields": copy.deepcopy(_ERROR_SCHEMA["properties"]["error"]["properties"]["fields"]),
    },
}


def openapi(app: "App") -> dict[str, Any]:
    """Build an OpenAPI document locally without starting application services."""
    limits = app._limits
    problem = app._config.server.errors == "problem"
    mime = _PROBLEM if problem else _JSON
    error = "#/components/schemas/ProblemDetails" if problem else _ERROR["$ref"]
    paths: dict[str, dict[str, Any]] = {}
    canonical: dict[str, str] = {}
    names = Counter(operation.name for operation in app._operations)
    for operation in sorted(app._operations, key=lambda item: (item.path, item.method, item.name)):
        path = canonical.setdefault(_PATH_PART.sub("{}", operation.path), operation.path)
        function = _handler(app, operation)
        spec = _operation(operation, function, path, mime, error)
        if names[operation.name] > 1:
            spec["operationId"] = f"{operation.name} {operation.method} {path}"
        paths.setdefault(path, {})[operation.method.lower()] = spec
    document = {
        # Only OpenAPI 3.2 has the `query` operation. Other apps keep 3.1, which more tools read.
        "openapi": "3.2.0" if any("query" in item for item in paths.values()) else "3.1.0",
        "info": {"title": "Vector2API", "version": "unversioned"},
        "paths": paths,
        "components": {
            "securitySchemes": {_BEARER: {"type": "http", "scheme": "bearer"}},
            "schemas": ({"ProblemDetails": copy.deepcopy(_PROBLEM_SCHEMA)} if problem else
                        {"VectorError": copy.deepcopy(_ERROR_SCHEMA)}),
        },
        "x-vector-limits": {
            "bodyBytes": limits.max_body_bytes,
            "headerBytes": limits.max_header_bytes,
            "queryBytes": 1024,
            "requestDeadlineSeconds": _finite(limits.request_deadline),
            "writeTimeoutSeconds": _finite(limits.write_timeout),
            "tenantInFlight": limits.tenant_inflight,
            "tenantRequestsPerSecond": _finite(limits.tenant_rate),
            "tenantBurst": limits.tenant_burst,
        },
    }
    # Old unit versions are marked deprecated, with their sunset date.
    return versions.openapi_marks(document, app._graph.units)


def _handler(app: "App", operation: Operation):
    if operation.native:
        return None
    unit, _, member = operation.name.rpartition(".")
    methods = [inspect.getattr_static(cls, member, None) for cls in app._graph.units if cls.__name__ == unit]
    methods = [method for method in methods if method is not None]
    return methods[0] if len(methods) == 1 else None


def _finite(value):
    return value if value is not None and math.isfinite(value) else None


def _operation(operation: Operation, function, path: str, error_mime: str, error_schema: str) -> dict:
    path_names = _PATH_PART.findall(path)
    parameters = [
        {"name": name, "in": "path", "required": True, "schema": _input(parameter.shape)}
        for name, parameter in zip(path_names, operation.path_params, strict=True)
    ]
    parameters.extend(
        {
            "name": parameter.name,
            "in": "query",
            "required": not parameter.optional,
            # A nullable query parameter is omitted on the wire.
            "schema": _input(dataclasses.replace(parameter.shape, nullable=False)),
        }
        for parameter in operation.query_params
    )
    if operation.keyed:
        parameters.append({
            "name": "Idempotency-Key", "in": "header", "required": False,
            "schema": {"type": "string", "minLength": 1, "maxLength": 255, "pattern": "^[!-~]+$"},
        })
    response = _success(operation, function)
    errors = dict(_COMMON_ERRORS)
    if not operation.public:
        errors["401"] = "E_UNAUTHORIZED"
    if not operation.public or operation.rate is not None:
        errors["429"] = "E_RATE_LIMIT"
    if operation.allow:
        errors["403"] = "E_FORBIDDEN"
    if operation.body is not None:
        errors.update({"413": "E_TOO_LARGE", "415": "E_MEDIA_TYPE"})
    if operation.keyed:
        errors[str(KeyReused.status)] = KeyReused.code

    spec: dict[str, Any] = {
        "operationId": operation.name,
        "tags": [operation.name.rpartition(".")[0]],
        "security": [] if operation.public else [{_BEARER: []}],
        "parameters": parameters,
        "responses": {
            "200": {"description": "Operation completed.", "content": response},
            **{status: _error(code, error_mime, error_schema) for status, code in sorted(errors.items())},
            "default": {
                "description": "Error returned by the application.",
                "content": {error_mime: {"schema": {"$ref": error_schema}}},
            },
        },
    }
    if operation.body is not None:
        spec["requestBody"] = {
            "required": True, "content": {_JSON: {"schema": _input(operation.body)}},
        }
    if operation.allow:
        spec["x-vector-permission"] = operation.allow
    if operation.gate is not None:
        spec["x-vector-unit-in-flight"] = operation.gate[1]
    if operation.rate is not None:
        spec["responses"]["429"]["headers"] = {
            "Retry-After": {"description": "Seconds left in the caller's rate window.",
                            "schema": {"type": "integer", "minimum": 1}},
        }
    return spec


def _error(code: str, mime: str, schema: str) -> dict:
    return {
        "description": code,
        "content": {mime: {"schema": {"$ref": schema}}},
        "x-vector-error-codes": [code],
    }


def _bounds(shape: Shape, minimum: str, maximum: str) -> dict:
    return {key: value for key, value in ((minimum, shape.min), (maximum, shape.max))
            if _finite(value) is not None}


def _optional(schema: dict, nullable: bool) -> dict:
    return {"anyOf": [schema, {"type": "null"}]} if nullable else schema


def _input(shape: Shape) -> dict:
    return _shape(shape, request=True)


def _shape(shape: Shape, *, request: bool) -> dict:
    match shape.kind:
        case "object":
            properties = {
                field.name: _shape(field.shape, request=request) for field in shape.fields
            }
            required = [field.name for field in shape.fields if field.required or not request]
            schema = _object(properties, required)
            if request:
                schema["additionalProperties"] = False
        case "list":
            assert shape.item is not None
            schema = {"type": "array", "items": _shape(shape.item, request=request)}
            if request:
                schema.update(_bounds(shape, "minItems", "maxItems"))
        case "union":
            schema = {"anyOf": [_shape(member, request=request) for member in shape.members]}
        case "choice":
            choices = sorted(shape.build)
            schema = {"enum": choices, "type": "integer" if type(choices[0]) is int else "string"}
        case "int" | "float":
            schema = {"type": "integer" if shape.kind == "int" else "number"}
            if request:
                schema.update(_bounds(shape, "minimum", "maximum"))
        case "bool":
            schema = {"type": "boolean"}
        case "str" | "secret":
            schema = {"type": "string"}
            if request:
                schema.update(_bounds(shape, "minLength", "maxLength"))
                # Four bytes a character at most, and never above the ceiling.
                schema["x-vector-max-bytes"] = min(shape.max * 4, MAX_TEXT_BYTES)
                if shape.pattern:
                    # The engine matches the whole text, a JSON Schema pattern any part of it.
                    schema["pattern"] = f"^(?:{shape.pattern})$"
            if shape.format:
                schema["format"] = "uri" if shape.format == "url" else shape.format
            if shape.kind == "secret":
                schema.update({"writeOnly": True, "format": "password"})
        case "date" | "datetime" | "uuid":
            schema = {"type": "string", "format": "date-time" if shape.kind == "datetime" else shape.kind}
        case "decimal":
            schema = {"type": "string"}
            if request:
                schema["pattern"] = r"^-?(?=[0-9.]{1,40}$)(?:0|[1-9][0-9]*)(?:\.[0-9]+)?$"
        case _:
            schema = {}
    return _optional(schema, shape.nullable)


def _object(properties: dict, required: list[str]) -> dict:
    schema = {"type": "object", "properties": properties}
    if required:
        schema["required"] = required
    return schema


def _base_hint(hint):
    seen = set()
    while isinstance(hint, typing.TypeAliasType) or typing.get_origin(hint) is typing.Annotated:
        if id(hint) in seen:
            return Any
        seen.add(id(hint))
        hint = hint.__value__ if isinstance(hint, typing.TypeAliasType) else typing.get_args(hint)[0]
    return hint


def _answer(hint, where: str, active: frozenset[int] = frozenset()) -> dict:
    hint = _base_hint(hint)
    if id(hint) in active:
        return {}
    active = active | {id(hint)}
    origin, arguments = typing.get_origin(hint), typing.get_args(hint)
    if hint is type(None):
        return {"type": "null"}
    if origin in (typing.Union, types.UnionType):
        alternatives = [_answer(member, where, active) for member in arguments]
        return {"anyOf": alternatives} if all(alternatives) else {}
    if origin in (list, tuple) or hint in (list, tuple):
        schema: dict[str, Any] = {"type": "array"}
        if origin is tuple and arguments and arguments[-1] is not Ellipsis:
            schema.update({
                "prefixItems": [_answer(member, where, active) for member in arguments],
                "minItems": len(arguments), "maxItems": len(arguments),
            })
        elif arguments:
            schema["items"] = _answer(arguments[0], where, active)
        return schema
    if origin is dict or hint is dict:
        schema = {"type": "object"}
        if len(arguments) == 2 and arguments[0] is str:
            schema["additionalProperties"] = _answer(arguments[1], where, active)
        return schema
    if isinstance(hint, type) and dataclasses.is_dataclass(hint):
        fields = dataclasses.fields(hint)
        try:
            annotations = hints(hint, where)
        except StartupError:
            annotations = {}
        properties = {
            field.name: _answer(annotations.get(field.name, Any), where, active)
            for field in fields
        }
        return _object(properties, list(properties))
    try:
        shape = shape_of(hint, where)
    except (StartupError, TypeError):
        return {}
    return _shape(shape, request=False) if shape.kind != "secret" else {}


def _success(operation: Operation, function) -> dict:
    if page := operation.page:
        # PagePlan.shown is the public projection, including when the engine also reads sort columns.
        properties = {
            field.name: _shape(field.shape, request=False)
            for field in page.shown
        }
        limit = next(parameter.shape.max for parameter in operation.query_params if parameter.name == "limit")
        rows = {"type": "array", "maxItems": limit, "items": _object(properties, list(properties))}
        schema = _object({"rows": rows, "next_cursor": {"type": ["string", "null"]}}, ["rows", "next_cursor"])
        return {_JSON: {"schema": schema}}
    if row := operation.row:
        properties = {field.name: _shape(field.shape, request=False) for field in row.shown}
        return {_JSON: {"schema": _object(properties, list(properties)) if properties else {"type": "null"}}}

    try:
        hint = _base_hint(answer_hint(hints(function, operation.name).get("return", Any))) if function else Any
    except StartupError:
        hint = Any
    if not operation.streams:
        return {_JSON: {"schema": _answer(hint, operation.name)}}
    stream_types = (Flow, AsyncIterable, AsyncIterator, AsyncGenerator)
    item = typing.get_args(hint) if typing.get_origin(hint) in stream_types else ()
    item_schema = _answer(item[0], operation.name) if item else {}
    return {
        "application/x-ndjson": {
            "schema": {"type": "string", "description": "One JSON value per line. Skip empty heartbeat lines."},
            "x-vector-item-schema": copy.deepcopy(item_schema),
        },
        "text/event-stream": {
            "schema": {"type": "string", "description": "One JSON value on each event's data line."},
            "x-vector-item-schema": item_schema,
            "x-vector-frame-bytes": 65536,
            "x-vector-lifetime-seconds": 3600,
        },
    }
