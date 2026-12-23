"""Build and plan GraphQL requests without invoking application operations."""

import json
import re
from dataclasses import dataclass
from typing import Any

from vector2.api.openapi import _answer, _handler
from vector2.core.errors import StartupError
from vector2.core.reply import answer_hint
from vector2.core.types import Shape, hints
from vector2.core.unit import READ_METHODS


MAX_DOCUMENT_BYTES = 64 * 1024
MAX_TOKENS = 1024
MAX_DEPTH = 8
MAX_COMPLEXITY = 256
MAX_WEIGHTED_COMPLEXITY = 512
MAX_ALIASES = 16
MAX_CALLS = 16
MAX_FIELD_BYTES = 256 * 1024
MAX_RESULT_BYTES = 1024 * 1024
_NAME = re.compile(r"[_A-Za-z][_A-Za-z0-9]*\Z")
_CODE = re.compile(r"E_[A-Z0-9_]{1,56}\Z")
_INTEGER = re.compile(r"-?(?:0|[1-9][0-9]{0,18})\Z")


@dataclass(frozen=True, slots=True)
class GraphqlOperation:
    """Routing metadata for the normal transport dispatcher."""

    method: str
    path: str
    path_names: list[str]
    query_names: list[str]
    has_body: bool


class GraphqlContracts:
    """One compiled schema and the operation metadata indexed by its plans."""

    def __init__(self, gql, schema, operations, fields, introspection):
        self._gql = gql
        self._schema = schema
        self._fields = fields
        self._rules = gql.specified_rules if introspection else (
            *gql.specified_rules, gql.NoSchemaIntrospectionCustomRule,
        )
        self.operations = operations
        self.sdl = gql.print_schema(schema) + "\n"

    def prepare(self, body: bytes):
        """Return native calls and a projection function for their ordered replies."""
        if len(body) > MAX_DOCUMENT_BYTES:
            return _refused("E_GRAPHQL_LIMIT")
        try:
            envelope = _load(body)
        except (ValueError, UnicodeError, RecursionError):
            return _refused("E_GRAPHQL_PARSE")
        if type(envelope) is not dict or type(envelope.get("query")) is not str:
            return _refused("E_GRAPHQL_PARSE")
        query = envelope["query"]
        variables = envelope.get("variables")
        operation_name = envelope.get("operationName")
        if ((variables is not None and type(variables) is not dict)
                or (operation_name is not None and type(operation_name) is not str)):
            return _refused("E_GRAPHQL_PARSE")

        gql = self._gql
        try:
            document = gql.parse(query, max_tokens=MAX_TOKENS)
        except RecursionError:
            return _refused("E_GRAPHQL_LIMIT")
        except gql.GraphQLError:
            return _refused("E_GRAPHQL_PARSE")
        except UnicodeError:
            return _refused("E_GRAPHQL_PARSE")
        code = _bounded_document(gql, self._schema, document)
        if code is not None:
            return _refused(code)
        try:
            if gql.validate(self._schema, document, rules=self._rules, max_errors=1):
                return _refused("E_GRAPHQL_VALIDATION")
        except RecursionError:
            return _refused("E_GRAPHQL_LIMIT")

        calls = []
        keys = []

        def planning(source, info, **arguments):
            if info.path.prev is not None:
                return gql.default_field_resolver(source, info, **arguments)
            index = self._fields.get((info.parent_type.name, info.field_name))
            if index is None:
                return True
            if len(calls) == MAX_CALLS:
                raise gql.GraphQLError("E_GRAPHQL_LIMIT", extensions={"code": "E_GRAPHQL_LIMIT"})
            keys.append(info.path.key)
            calls.append(_call(index, self.operations[index], arguments))
            return None

        def execute(resolver):
            return gql.execute_sync(
                self._schema, document, variable_values=variables,
                operation_name=operation_name, field_resolver=resolver,
            )

        try:
            preflight = execute(planning)
        except (ValueError, TypeError, RecursionError):
            return _refused("E_GRAPHQL_VALIDATION")
        if preflight.errors:
            if any(error.extensions.get("code") == "E_GRAPHQL_LIMIT" for error in preflight.errors):
                return _refused("E_GRAPHQL_LIMIT")
            return _refused("E_GRAPHQL_VALIDATION")

        def finish(replies):
            if len(replies) != len(keys):
                return _errors("E_INTERNAL")
            values = {}
            errors = []
            for key, (error, response) in zip(keys, replies, strict=True):
                if error is not None:
                    errors.append(_safe_code(error))
                    values[key] = None
                    continue
                if len(response) > MAX_FIELD_BYTES:
                    errors.append("E_TOO_LARGE")
                    values[key] = None
                    continue
                try:
                    values[key] = _load(response)
                except (ValueError, UnicodeError, RecursionError):
                    errors.append("E_INTERNAL")
                    values[key] = None

            def projecting(source, info, **arguments):
                if info.path.prev is not None:
                    return gql.default_field_resolver(source, info, **arguments)
                return values.get(info.path.key, True)

            try:
                result = execute(projecting)
                if result.errors:
                    errors.extend("E_GRAPHQL_EXECUTION" for _ in result.errors)
                exported = {"data": result.data}
                if errors:
                    exported["errors"] = [_error(error) for error in errors]
                encoded = _dump(exported)
            except (ValueError, TypeError, RecursionError):
                return _errors("E_GRAPHQL_EXECUTION")
            return encoded if len(encoded) <= MAX_RESULT_BYTES else _errors("E_TOO_LARGE")

        return calls, finish


def graphql_contracts(app, *, introspection: bool = False) -> GraphqlContracts:
    """Compile a GraphQL schema when the optional graphql package is installed."""
    try:
        import graphql as gql
    except ImportError:
        raise StartupError("Install Vector2API with the [graphql] extra to enable GraphQL.") from None

    builder = _Schema(gql)
    operations = []
    roots = {"Query": {}, "Mutation": {}}
    fields = {}
    for operation in sorted(app._operations, key=lambda op: (op.name, op.method, op.path)):
        if operation.streams:
            continue
        name = _valid_name(operation.name.replace(".", "_"))
        root = "Query" if operation.method in READ_METHODS else "Mutation"
        if name in roots[root]:
            raise StartupError("Give each GraphQL root operation a unique unit and handler name.")
        args = {}
        for location, parameters in (("path", operation.path_params), ("query", operation.query_params)):
            for parameter in parameters:
                key = _valid_name(f"{location}_{parameter.name}")
                type_ = builder.input(parameter.shape)
                if not parameter.optional:
                    type_ = gql.GraphQLNonNull(type_)
                args[key] = gql.GraphQLArgument(type_)
        if operation.body is not None:
            args["body"] = gql.GraphQLArgument(gql.GraphQLNonNull(builder.input(operation.body)))
        roots[root][name] = gql.GraphQLField(
            builder.output(_output_schema(app, operation)), args=args,
        )
        fields[root, name] = len(operations)
        operations.append(GraphqlOperation(
            operation.method, operation.path, [parameter.name for parameter in operation.path_params],
            [parameter.name for parameter in operation.query_params], operation.body is not None,
        ))
    query = roots["Query"] or {"_vector": gql.GraphQLField(gql.GraphQLBoolean)}
    mutation = roots["Mutation"]
    schema = gql.GraphQLSchema(
        query=gql.GraphQLObjectType("Query", query),
        mutation=gql.GraphQLObjectType("Mutation", mutation) if mutation else None,
    )
    if gql.validate_schema(schema):
        raise StartupError("GraphQL operation types and names must form a valid schema.")
    return GraphqlContracts(gql, schema, operations, fields, introspection)


def _valid_name(name: str) -> str:
    if name.startswith("__") or not _NAME.fullmatch(name):
        raise StartupError("GraphQL contract names must use ASCII letters, digits or underscores.")
    return name


def _output_schema(app, operation) -> dict:
    if page := operation.page:
        from vector2.api.openapi import _shape

        properties = {field.name: _shape(field.shape, request=False) for field in page.shown}
        return {"type": "object", "properties": {
            "rows": {"type": "array", "items": {"type": "object", "properties": properties}},
            "next_cursor": {"type": "string"},
        }}
    if row := operation.row:
        from vector2.api.openapi import _shape

        return {"type": "object", "properties": {field.name: _shape(field.shape, request=False) for field in row.shown}}
    function = _handler(app, operation)
    hint = answer_hint(hints(function, operation.name).get("return", Any))
    return _answer(hint, operation.name) if function else {}


def _int64(value):
    if type(value) is str and _INTEGER.fullmatch(value):
        value = int(value)
    if type(value) is not int or not -(2**63) <= value < 2**63:
        raise ValueError("E_GRAPHQL_VALIDATION")
    return value


class _Schema:
    def __init__(self, gql):
        self.gql = gql
        self.types = 0
        self.int64 = gql.GraphQLScalarType(
            "Int64", description="A signed 64-bit integer returned as decimal text.",
            serialize=lambda value: str(_int64(value)), parse_value=_int64,
            parse_literal=lambda node, variables=None: _int64(gql.value_from_ast_untyped(node, variables)),
        )
        self.json = gql.GraphQLScalarType("JSON")

    def name(self, prefix):
        self.types += 1
        return f"{prefix}{self.types}"

    def input(self, shape: Shape):
        gql = self.gql
        if shape.kind == "object" and shape.fields:
            fields = {}
            for field in shape.fields:
                type_ = self.input(field.shape)
                if field.required and not field.shape.nullable:
                    type_ = gql.GraphQLNonNull(type_)
                fields[_valid_name(field.name)] = gql.GraphQLInputField(type_)
            return gql.GraphQLInputObjectType(self.name("Input"), fields)
        if shape.kind == "list":
            assert shape.item is not None
            item = self.input(shape.item)
            return gql.GraphQLList(item if shape.item.nullable else gql.GraphQLNonNull(item))
        if shape.kind == "choice":
            return self.int64 if type(next(iter(shape.build))) is int else gql.GraphQLString
        return {
            "int": self.int64, "float": gql.GraphQLFloat, "bool": gql.GraphQLBoolean,
            "object": self.json,
        }.get(shape.kind, gql.GraphQLString)

    def output(self, schema: dict):
        gql = self.gql
        if alternatives := schema.get("anyOf"):
            values = [item for item in alternatives if item.get("type") != "null"]
            return self.output(values[0]) if len(values) == 1 else self.json
        kind = schema.get("type")
        if kind == "object" and schema.get("properties"):
            fields = {
                _valid_name(name): gql.GraphQLField(self.output(item))
                for name, item in schema["properties"].items()
            }
            return gql.GraphQLObjectType(self.name("Output"), fields)
        if kind == "array" and "items" in schema:
            return gql.GraphQLList(self.output(schema["items"]))
        return {
            "integer": self.int64, "number": gql.GraphQLFloat,
            "boolean": gql.GraphQLBoolean, "string": gql.GraphQLString,
        }.get(kind, self.json)


def _bounded_document(gql, schema, document) -> str | None:
    operations = [node for node in document.definitions if isinstance(node, gql.OperationDefinitionNode)]
    if len(operations) != 1:
        return "E_GRAPHQL_LIMIT"
    fragments = {
        node.name.value: node for node in document.definitions if isinstance(node, gql.FragmentDefinitionNode)
    }
    operation = operations[0]
    expanded = aliases = weighted = 0
    todo = [(operation.selection_set, schema.get_root_type(operation.operation), 1, 1, ())]
    while todo:
        selection, scope, depth, multiplier, active = todo.pop()
        if depth > MAX_DEPTH:
            return "E_GRAPHQL_LIMIT"
        for node in selection.selections:
            expanded += 1
            if expanded > MAX_COMPLEXITY:
                return "E_GRAPHQL_LIMIT"
            if isinstance(node, gql.FieldNode):
                weighted += multiplier
                if weighted > MAX_WEIGHTED_COMPLEXITY:
                    return "E_GRAPHQL_LIMIT"
                if node.alias is not None:
                    aliases += 1
                    if aliases > MAX_ALIASES:
                        return "E_GRAPHQL_LIMIT"
                if node.selection_set is not None:
                    field = scope.fields.get(node.name.value) if gql.is_object_type(scope) else None
                    child = field.type if field is not None else None
                    child_weight = multiplier
                    while gql.is_wrapping_type(child):
                        if gql.is_list_type(child):
                            child_weight *= 4
                        child = child.of_type
                    todo.append((node.selection_set, child, depth + 1, child_weight, active))
            elif isinstance(node, gql.InlineFragmentNode):
                child = schema.get_type(node.type_condition.name.value) if node.type_condition else scope
                todo.append((node.selection_set, child, depth, multiplier, active))
            elif isinstance(node, gql.FragmentSpreadNode):
                name = node.name.value
                if name in active or name not in fragments:
                    return "E_GRAPHQL_VALIDATION"
                fragment = fragments[name]
                child = schema.get_type(fragment.type_condition.name.value)
                todo.append((fragment.selection_set, child, depth, multiplier, (*active, name)))
    return None


def _call(index: int, operation: GraphqlOperation, arguments: dict):
    values = {}
    for location, names in (("path", operation.path_names), ("query", operation.query_names)):
        for name in names:
            value = arguments.get(f"{location}_{name}")
            if value is not None:
                values[name] = value if type(value) is str else _dump(value).decode("ascii")
    return index, values, _dump(arguments["body"]) if operation.has_body else b""


def _unique_pairs(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate JSON key")
        result[key] = value
    return result


def _invalid_constant(_value):
    raise ValueError("non-finite JSON value")


def _load(data: bytes):
    return json.loads(data.decode("utf-8"), object_pairs_hook=_unique_pairs, parse_constant=_invalid_constant)


def _dump(value) -> bytes:
    return json.dumps(value, ensure_ascii=True, allow_nan=False, separators=(",", ":")).encode("ascii")


def _safe_code(code):
    return code if type(code) is str and _CODE.fullmatch(code) else "E_INTERNAL"


def _error(code: str) -> dict:
    return {"message": code, "extensions": {"code": code}}


def _errors(code: str) -> bytes:
    return _dump({"errors": [_error(code)]})


def _refused(code: str):
    response = _errors(code)
    return [], lambda _replies: response
