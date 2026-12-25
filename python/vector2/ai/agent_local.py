"""Calls of declared app operations for an agent, in this process, with the same checks as HTTP.

The engine (crates/v2-core/src/app.rs) checks, in this order: the caller's token, the route
permission, the tenant and unit concurrency gates, the typed path and query values, the
`Idempotency-Key`, the JSON body type, and only then runs the handler through the unit's own
transaction wrapper. `LocalTools.call` repeats those checks in Python, decodes with the same native
decoder the jobs use (`_native.check`), and then calls `Operation.call` as the engine does.
`tests/test_ai_agent_local.py` compares its answers with `TestApp.call` on the same requests.

Not repeated: the tenant concurrency gate (a per-tenant parallel limit) and the HTTP body limit.
The arguments are bounded at 64 KiB instead. The planner never gets a raw route, a stream,
a public operation or another agent route, because `check_operation` refuses them at startup.
"""

import dataclasses
import datetime as dt
import enum
import json
import math
import re
from collections.abc import Mapping
from typing import Any

from vector2 import _native
from vector2.core.unit import ClientAddress
from vector2.devtools.mcp.operations import AppTools
from vector2.core.errors import Forbidden, Invalid, Overloaded, StartupError
from vector2.core.unit import Caller

MAX_ARGUMENT_BYTES = 65536
MAX_RESULT_BYTES = 16384


def tool_name(where: str) -> str:
    """`Orders.refund` becomes `orders.refund`, and `OrderItems.refund` becomes `order_items.refund`."""
    unit, _, method = where.partition(".")
    return f"{re.sub(r'(?<!^)(?=[A-Z])', '_', unit).lower()}.{method}"


def check_operation(op, *, where: str) -> None:
    """Refuse, at startup, an operation an agent may not call through this path."""
    if op.call is None or op.native:
        raise StartupError(
            f"{where}: an agent cannot call a native page or row. Use a @query or @command."
        )
    if op.streams:
        raise StartupError(
            f"{where}: an agent cannot call a stream. Use a @query or @command."
        )
    if op.raw:
        raise StartupError(f"{where}: an agent cannot call a raw route.")
    if op.public:
        raise StartupError(
            f"{where}: an agent calls only authenticated operations. Remove public=True."
        )
    if not op.allow:
        raise StartupError(
            f"{where}: an agent calls only operations with allow=, so the permission is checked."
        )


class _Again:
    """What `transactional` and `untransacted` expect: the arguments, the caller and the route key."""

    __slots__ = ("_args", "caller", "key")

    def __init__(self, args: tuple, caller: Caller, key: tuple[str, str] | None):
        self._args, self.caller, self.key = args, caller, key

    def __call__(self) -> tuple:
        return self._args


def _json(value: object, where: str) -> str:
    try:
        text = json.dumps(
            value, ensure_ascii=False, allow_nan=False, separators=(",", ":")
        )
    except TypeError, ValueError, RecursionError:
        raise Invalid(f"{where}: send finite, JSON-compatible values.") from None
    if len(text.encode("utf-8")) > MAX_ARGUMENT_BYTES:
        raise Invalid(f"{where}: keep the arguments within 64 KiB.")
    return text


def _decode(shape, value: object, where: str):
    decoded, problems = _native.check(shape, _json(value, where))
    if problems:
        raise Invalid(f"{where} does not match its declared type.")
    return decoded


def plain(value: object, depth: int = 0) -> Any:
    """A JSON-compatible copy of a handler result, bounded in size, for the planner."""
    if depth > 32:
        raise Invalid("The tool result is nested too deeply.")
    if value is None or type(value) in (str, int, bool):
        return value
    if type(value) is float:
        return value if math.isfinite(value) else None
    if isinstance(value, enum.Enum):
        return plain(value.value, depth + 1)
    if isinstance(value, (dt.date, dt.datetime)):
        return value.isoformat()
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return {
            f.name: plain(getattr(value, f.name), depth + 1)
            for f in dataclasses.fields(value)
        }
    if isinstance(value, (list, tuple)):
        return [plain(item, depth + 1) for item in value]
    if isinstance(value, Mapping):
        return {str(k): plain(v, depth + 1) for k, v in value.items()}
    return str(value)


@dataclasses.dataclass(slots=True)
class _Gate:
    limit: int
    used: int = 0


class LocalTools:
    """The app operations an agent may call, keyed by tool name, with the engine's checks in Python."""

    def __init__(self, operations: Mapping[str, Any]):
        self._ops = dict(operations)
        self._gates: dict[int, _Gate] = {}
        for op in self._ops.values():
            if op.gate is not None and op.gate[0] not in self._gates:
                self._gates[op.gate[0]] = _Gate(op.gate[1])

    def names(self) -> tuple[str, ...]:
        return tuple(self._ops)

    def schemas(self) -> tuple[dict, ...]:
        """`Tools.schemas()` shape: name, description and inputSchema, one per tool."""
        return tuple(
            {
                "name": name,
                "description": f"Call {name} of this app.",
                "inputSchema": AppTools._schema(op),
            }
            for name, op in self._ops.items()
        )

    def operation(self, name: str):
        return self._ops.get(name)

    async def call(
        self,
        name: str,
        arguments: dict,
        caller: Caller,
        *,
        key: tuple[str, str] | None = None,
    ):
        """Run one declared operation as `caller`. Refusals are `Forbidden`, bad values `Invalid`."""
        op = self._ops.get(name)
        if op is None or op.allow not in caller.permissions:
            raise Forbidden("The selected operation is unavailable to this caller.")
        if type(arguments) is not dict:
            raise Invalid("Supply tool arguments as a JSON object.")
        unknown = set(arguments) - _known(op)
        if unknown:
            raise Invalid(f"{name} does not take {', '.join(sorted(unknown))}.")
        args = []
        for kind, index in op.sources:
            if kind == "caller":
                args.append(caller)
            elif kind == "client":
                args.append(ClientAddress())
            elif kind == "body":
                if "body" not in arguments:
                    raise Invalid(f"{name} needs a body.")
                args.append(_decode(op.body, arguments["body"], f"{name} body"))
            else:
                parameter = (
                    op.path_params[index] if kind == "path" else op.query_params[index]
                )
                field = f"{kind}_{parameter.name}"
                if field not in arguments:
                    if not parameter.optional:
                        raise Invalid(f"{name} needs {field}.")
                    args.append(parameter.default)
                    continue
                args.append(
                    _decode(parameter.shape, arguments[field], f"{name} {field}")
                )
        gate = self._gates.get(op.gate[0]) if op.gate is not None else None
        if gate is not None:
            if gate.used >= gate.limit:
                raise Overloaded("This operation is busy. Try again shortly.")
            gate.used += 1
        try:
            if op.fresh:
                result = await op.call(
                    _Again(tuple(args), caller, key if op.keyed else None)
                )
            else:
                result = op.call(*args)
                if op.is_async:
                    result = await result
        finally:
            if gate is not None:
                gate.used -= 1
        value = plain(result)
        if (
            len(json.dumps(value, ensure_ascii=False, allow_nan=False).encode("utf-8"))
            > MAX_RESULT_BYTES
        ):
            return {"error": "result too large to show"}
        return value


def _known(op) -> set[str]:
    names = {f"path_{p.name}" for p in op.path_params} | {
        f"query_{p.name}" for p in op.query_params
    }
    return names | {"body"} if op.body is not None else names


def from_app(
    compiled,
    wanted: tuple[str, ...],
    *,
    refused_ops: frozenset[str] = frozenset(),
    refused_units: frozenset[str] = frozenset(),
) -> LocalTools:
    """The operations an agent declares, taken from the app's compiled operations, checked now.

    `wanted` holds the tool names (`orders.refund`). A name that no operation has is a startup error.
    `refused_ops` and `refused_units` name the agent routes and the reviewer operations of agent units:
    an agent may never call them, so that an agent can never approve its own calls.
    """
    by_name: dict[str, Any] = {}
    declared = set(wanted)
    for op in compiled:
        name = tool_name(op.name)
        if name not in declared:
            continue
        if name in by_name:
            raise StartupError(
                f"Two operations are named {name}. Rename one of their units or methods."
            )
        by_name[name] = op
    selected = {}
    for name in wanted:
        op = by_name.get(name)
        if op is None:
            raise StartupError(
                f"The agent declares {name}, which is no operation of this app."
            )
        if op.name in refused_ops or op.name.partition(".")[0] in refused_units:
            raise StartupError(
                f"{name} is an agent operation. An agent may not call another agent or the reviewer routes."
            )
        check_operation(op, where=name)
        selected[name] = op
    return LocalTools(selected)
