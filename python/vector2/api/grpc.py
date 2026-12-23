"""Compile the application's operation contracts into one protobuf file."""

import dataclasses
import re
import types
import typing
from collections.abc import AsyncGenerator, AsyncIterable, AsyncIterator
from typing import TYPE_CHECKING, Any

from vector2.api.openapi import _base_hint, _handler
from vector2.core.errors import StartupError
from vector2.core.reply import answer_hint
from vector2.core.types import FieldShape, Shape, hints, shape_of
from vector2.runtime.flow import Flow

if TYPE_CHECKING:
    from vector2.api.app import App


_PACKAGE = "vector2"
_FILENAME = "vector2.proto"
_IDENTIFIER = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
_STREAMS = (Flow, AsyncIterable, AsyncIterator, AsyncGenerator)
_SCALARS = {
    "int": "int64",
    "float": "double",
    "bool": "bool",
    "str": "string",
    "secret": "string",
    "decimal": "string",
    "date": "string",
    "datetime": "string",
    "uuid": "string",
}


@dataclasses.dataclass(frozen=True, slots=True)
class GrpcMethod:
    """One RPC and its existing HTTP operation contract."""

    rpc: str
    request_name: str
    response_name: str
    http_method: str
    http_path: str
    path_names: list[str]
    query_names: list[str]
    has_body: bool
    streaming: bool


@dataclasses.dataclass(frozen=True, slots=True)
class GrpcContracts:
    """Equivalent proto text and serialized FileDescriptorSet for one app."""

    proto: str
    descriptor: bytes
    methods: list[GrpcMethod]


def grpc_contracts(app: "App") -> GrpcContracts:
    """Generate the offline gRPC contract using the optional protobuf package."""
    try:
        from google.protobuf import descriptor_pb2 as pb, descriptor_pool
    except ImportError:
        raise StartupError("Install Vector2API with the [grpc] extra to use gRPC contracts.") from None

    generated = pb.FileDescriptorSet()
    file = generated.file.add(name=_FILENAME, package=_PACKAGE, syntax="proto2")
    builder = _Builder(pb.FieldDescriptorProto, file)
    methods = []
    services = {}
    routes = set()
    for operation in sorted(app._operations, key=lambda op: (op.name, op.method, op.path)):
        unit, _, member = operation.name.rpartition(".")
        _name(unit)
        rpc_name = _rpc_name(member)
        rpc = f"/{_PACKAGE}.{unit}/{rpc_name}"
        if rpc in routes:
            raise StartupError("Give each gRPC operation in a unit a unique PascalCase name.")
        routes.add(rpc)
        if unit not in services:
            services[unit] = file.service.add(name=unit)
        service = services[unit]
        request = builder.message("Request")
        for location, parameters in (("path", operation.path_params), ("query", operation.query_params)):
            for parameter in parameters:
                # Absent path and query values reach the normal argument validator.
                value = builder.type_of(dataclasses.replace(parameter.shape, nullable=False))
                builder.field(request, f"{location}_{parameter.name}", value)
        if operation.body is not None:
            builder.field(request, "body", builder.type_of(operation.body))
        response = builder.message("Response")
        answer = _answer(app, operation)
        if answer.kind != "none":
            builder.field(response, "value", builder.type_of(answer))
        request_name = f"{_PACKAGE}.{request.name}"
        response_name = f"{_PACKAGE}.{response.name}"
        service.method.add(
            name=rpc_name,
            input_type=f".{request_name}",
            output_type=f".{response_name}",
            server_streaming=operation.streams,
        )
        methods.append(GrpcMethod(
            rpc=rpc,
            request_name=request_name,
            response_name=response_name,
            http_method=operation.method,
            http_path=operation.path,
            path_names=[p.name for p in operation.path_params],
            query_names=[p.name for p in operation.query_params],
            has_body=operation.body is not None,
            streaming=operation.streams,
        ))
    try:
        descriptor_pool.DescriptorPool().Add(file)
    except (TypeError, ValueError):
        raise StartupError("The gRPC contract has conflicting or invalid protobuf names.") from None
    return GrpcContracts(builder.render(), generated.SerializeToString(deterministic=True), methods)


def _name(value: str) -> str:
    if not _IDENTIFIER.fullmatch(value):
        raise StartupError("Use ASCII letters, digits or underscores for gRPC contract names.")
    return value


def _rpc_name(member: str) -> str:
    _name(member)
    return _name("".join(word[:1].upper() + word[1:] for word in member.split("_")))


def _answer(app: "App", operation) -> Shape:
    if page := operation.page:
        row = Shape("object", fields=tuple(page.shown))
        return Shape("object", fields=(
            FieldShape("rows", Shape("list", item=row), True),
            FieldShape("next_cursor", Shape("str", nullable=True), True),
        ))
    if row := operation.row:
        return Shape("object", fields=tuple(row.shown))
    handler = _handler(app, operation)
    hint = answer_hint(hints(handler, operation.name).get("return", Any)) if handler else Any
    if operation.streams:
        hint = _base_hint(hint)
        origin = typing.get_origin(hint)
        hint = typing.get_args(hint)[0] if origin in _STREAMS else Any
        # Stream items representing null still need a protobuf message frame.
        if _base_hint(hint) is type(None):
            return Shape("json")
    return _output(hint, operation.name)


def _output(hint, where: str, active: frozenset[int] = frozenset()) -> Shape:
    hint = _base_hint(hint)
    if id(hint) in active:
        return Shape("json")
    active = active | {id(hint)}
    if hint is type(None):
        return Shape("none")
    origin, args = typing.get_origin(hint), typing.get_args(hint)
    if origin in (types.UnionType, typing.Union):
        remaining = [member for member in args if member is not type(None)]
        if len(remaining) == 1:
            return dataclasses.replace(_output(remaining[0], where, active), nullable=True)
        return Shape("json")
    if origin is list:
        return Shape("list", item=_output(args[0], where, active))
    if isinstance(hint, type) and dataclasses.is_dataclass(hint):
        annotations = hints(hint, where)
        return Shape("object", fields=tuple(
            FieldShape(field.name, _output(annotations.get(field.name, Any), where, active), True)
            for field in dataclasses.fields(hint)
        ))
    try:
        shape = shape_of(hint, where)
    except (StartupError, TypeError):
        return Shape("json")
    return Shape("json") if shape.kind == "secret" else shape


class _Builder:
    def __init__(self, field_proto, file):
        self.field_proto = field_proto
        self.file = file
        self.json = None

    def message(self, kind: str):
        return self.file.message_type.add(name=f"Vector{kind}_{len(self.file.message_type) + 1}")

    def field(self, message, name: str, value: str, *, repeated=False, oneof=False):
        field = self.message_field(message, _name(name), value, repeated)
        if oneof:
            field.oneof_index = 0

    def message_field(self, message, name: str, value: str, repeated: bool):
        fp = self.field_proto
        field = message.field.add(
            name=name,
            number=len(message.field) + 1,
            label=fp.LABEL_REPEATED if repeated else fp.LABEL_OPTIONAL,
        )
        if value.startswith("."):
            field.type = fp.TYPE_MESSAGE
            field.type_name = value
        else:
            field.type = getattr(fp, f"TYPE_{value.upper()}")
        return field

    def type_of(self, shape: Shape) -> str:
        if shape.nullable:
            message = self.message("Nullable")
            message.oneof_decl.add(name="kind")
            self.field(message, "value", self.type_of(dataclasses.replace(shape, nullable=False)), oneof=True)
            self.field(message, "null", "bool", oneof=True)
        elif shape.kind in _SCALARS:
            return _SCALARS[shape.kind]
        elif shape.kind == "choice":
            return "int64" if type(next(iter(shape.build))) is int else "string"
        elif shape.kind == "list":
            assert shape.item is not None
            message = self.message("List")
            self.field(message, "items", self.type_of(shape.item), repeated=True)
        elif shape.kind == "object":
            message = self.message("Object")
            for field in shape.fields:
                self.field(message, field.name, self.type_of(field.shape))
        else:
            if self.json is None:
                self.json = self.file.message_type.add(name="VectorJson")
                self.field(self.json, "json", "bytes")
            message = self.json
        return f".{_PACKAGE}.{message.name}"

    def render(self) -> str:
        lines = [f'syntax = "{self.file.syntax}";', f"package {self.file.package};", ""]
        for message in self.file.message_type:
            lines.append(f"message {message.name} {{")
            if message.oneof_decl:
                lines.append(f"  oneof {message.oneof_decl[0].name} {{")
            for field in message.field:
                field_type = field.type_name
                if not field_type:
                    field_type = self.field_proto.Type.Name(field.type).removeprefix("TYPE_").lower()
                prefix = "" if field.HasField("oneof_index") else (
                    "repeated " if field.label == self.field_proto.LABEL_REPEATED else "optional "
                )
                indent = "    " if field.HasField("oneof_index") else "  "
                lines.append(f"{indent}{prefix}{field_type} {field.name} = {field.number};")
            if message.oneof_decl:
                lines.append("  }")
            lines.extend(("}", ""))
        for service in self.file.service:
            lines.append(f"service {service.name} {{")
            for method in service.method:
                stream = "stream " if method.server_streaming else ""
                lines.append(f"  rpc {method.name} ({method.input_type}) returns ({stream}{method.output_type});")
            lines.extend(("}", ""))
        return "\n".join(lines)
