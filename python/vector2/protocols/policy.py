"""One operation policy for every protocol adapter (JSON-RPC, A2A, AG-UI, NLWeb, UTCP).

Each protocol is a thin adapter. None of them checks permissions itself: they all
call `Policy.invoke`, so the same rules apply everywhere:

- the operation must be declared, and must be exposed to that protocol
  (`expose=frozenset()` hides it from all protocols, the generalised `mcp=False`);
- the verified caller needs the operation's permission;
- arguments are an object with only declared fields of the declared scalar types,
  at most 64 KiB of JSON, strings at most 4096 characters;
- an `approval=True` operation needs `approved=True`, which only a trusted human
  review handler may pass. No protocol adapter passes it.
- the result is bounded JSON (256 KiB).

Spec: none. This is internal. Each adapter names the spec it targets.
"""

import json
import re
from collections.abc import Awaitable, Callable, Mapping, Sequence
from dataclasses import dataclass, field

from vector2.core.unit import Caller

PROTOCOLS = frozenset({"jsonrpc", "a2a", "agui", "nlweb", "utcp"})
MAX_OPERATIONS = 64
MAX_ARGUMENTS = 64 * 1024
MAX_RESULT = 256 * 1024
MAX_STRING = 4096
_NAME = re.compile(r"[a-z][a-z0-9_.]{0,119}\Z")
_SCALARS = (str, int, float, bool)
_CODES = {
    "E_NOT_FOUND", "E_FORBIDDEN", "E_APPROVAL", "E_VALIDATION", "E_TOO_LARGE",
    "E_OVERLOAD", "E_INTERNAL",
}


class PolicyDenied(Exception):
    """A refused call. `code` is stable; `message` is safe to show a remote client."""

    def __init__(self, code: str, message: str):
        if code not in _CODES:
            raise ValueError(code)
        super().__init__(message)
        self.code = code
        self.message = message


Handler = Callable[[dict, Caller], Awaitable[object]]


@dataclass(frozen=True, slots=True)
class Operation:
    """A declared operation: its permission, its typed arguments and where it is exposed."""

    name: str
    handler: Handler
    permission: str
    params: Mapping[str, type] = field(default_factory=dict)
    required: frozenset[str] = frozenset()
    expose: frozenset[str] = PROTOCOLS
    approval: bool = False
    description: str = ""


class Policy:
    """The single gate. Protocol adapters call `invoke`; they never call handlers directly."""

    def __init__(self, operations: Sequence[Operation]):
        if len(operations) > MAX_OPERATIONS:
            raise ValueError(f"Declare at most {MAX_OPERATIONS} operations")
        self._ops: dict[str, Operation] = {}
        for op in operations:
            if not _NAME.fullmatch(op.name) or op.name in self._ops:
                raise ValueError("Give each operation a distinct lowercase name")
            if not op.permission or not op.expose <= PROTOCOLS or not op.required <= set(op.params):
                raise ValueError(f"Check the permission, exposure and required fields of {op.name}")
            if any(kind not in _SCALARS for kind in op.params.values()):
                raise ValueError(f"{op.name} may declare only str, int, float and bool fields")
            self._ops[op.name] = op

    def visible(self, caller: Caller, protocol: str) -> list[dict]:
        """Describe the operations this caller may use through this protocol."""
        return [
            {"name": op.name, "description": op.description,
             "inputSchema": _schema(op)}
            for op in self._ops.values()
            if protocol in op.expose and op.permission in caller.permissions
        ]

    def describe(self, name: str, protocol: str) -> dict | None:
        """Describe one operation for a protocol without a caller. Used for public cards only."""
        op = self._ops.get(name)
        if op is None or protocol not in op.expose:
            return None
        return {"name": op.name, "description": op.description, "inputSchema": _schema(op)}

    async def invoke(self, protocol: str, name: object, arguments: object, caller: Caller,
                     *, approved: bool = False) -> object:
        """Check every rule above, then run the handler and bound its result."""
        if protocol not in PROTOCOLS:
            raise ValueError(f"Unknown protocol {protocol!r}")
        op = self._ops.get(name) if isinstance(name, str) else None
        # A hidden operation and an unknown one get the same answer, so a caller cannot probe names.
        if op is None or protocol not in op.expose or op.permission not in caller.permissions:
            raise PolicyDenied("E_NOT_FOUND", "Use an operation that exists for this caller.")
        values = _check_arguments(op, arguments)
        if op.approval and approved is not True:
            raise PolicyDenied("E_APPROVAL", "This operation needs an approval from a human reviewer.")
        try:
            result = await op.handler(values, caller)
        except PolicyDenied:
            raise
        except (ValueError, TypeError) as error:
            raise PolicyDenied("E_VALIDATION", str(error)[:200]) from None
        except Exception:
            raise PolicyDenied("E_INTERNAL", "The operation failed. See the app logs.") from None
        return _bounded(result)


def _schema(op: Operation) -> dict:
    names = {str: "string", int: "integer", float: "number", bool: "boolean"}
    return {
        "type": "object",
        "properties": {key: {"type": names[kind]} for key, kind in op.params.items()},
        "required": sorted(op.required),
        "additionalProperties": False,
    }


def _check_arguments(op: Operation, arguments: object) -> dict:
    if type(arguments) is not dict:
        raise PolicyDenied("E_VALIDATION", "Send the arguments as a JSON object.")
    try:
        size = len(json.dumps(arguments, allow_nan=False, ensure_ascii=False).encode("utf-8"))
    except (ValueError, TypeError, RecursionError):
        raise PolicyDenied("E_VALIDATION", "Send finite, bounded arguments.") from None
    if size > MAX_ARGUMENTS:
        raise PolicyDenied("E_TOO_LARGE", "Keep the arguments within 64 KiB.")
    unknown = set(arguments) - set(op.params)
    if unknown:
        raise PolicyDenied("E_VALIDATION", "Remove fields the operation does not declare.")
    missing = op.required - set(arguments)
    if missing:
        raise PolicyDenied("E_VALIDATION", "Send every required field.")
    for key, value in arguments.items():
        kind = op.params[key]
        if type(value) is not kind and not (kind is float and type(value) is int):
            raise PolicyDenied("E_VALIDATION", f"Field {key} needs the declared type.")
        if type(value) is str and len(value) > MAX_STRING:
            raise PolicyDenied("E_VALIDATION", f"Keep {key} within 4096 characters.")
    return dict(arguments)


def _bounded(result: object) -> object:
    try:
        size = len(json.dumps(result, allow_nan=False, ensure_ascii=False).encode("utf-8"))
    except (ValueError, TypeError, RecursionError):
        raise PolicyDenied("E_INTERNAL", "The operation returned a value that is not JSON.") from None
    if size > MAX_RESULT:
        raise PolicyDenied("E_TOO_LARGE", "The result is larger than 256 KiB.")
    return result
