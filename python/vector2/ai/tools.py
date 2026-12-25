"""Delegate declared operations through the normal app checks."""

import json
from hashlib import sha256
from pathlib import Path
from secrets import token_urlsafe
from time import monotonic
from collections.abc import Mapping, Sequence
from typing import Protocol

from vector2.ai.gateway import caller
from vector2.ai.run import use
from vector2.devtools.guard.policy import Policy
from vector2.devtools.guard.guard import Guard
from vector2.devtools.mcp.operations import AppTools
from vector2.config.secret import Secret
from vector2.core.errors import CliError, Forbidden, Invalid
from vector2.core.unit import READ_METHODS
from vector2.runtime.pools import Pool


_APP_CALLS = Pool("agent-app-tools", size=4, queue=12)
_MAX_APPROVALS = 256


class Verifier(Protocol):
    """The same live P24 token verifier that protects the target app."""

    def authenticate(self, token: bytes) -> tuple[str, str, list[str]] | None: ...


def _payload(arguments) -> bytes:
    if type(arguments) is not dict:
        raise Invalid("Supply tool arguments as a JSON object.")
    try:
        payload = json.dumps(arguments, sort_keys=True, allow_nan=False, ensure_ascii=False,
                             separators=(",", ":")).encode("utf-8")
    except (ValueError, TypeError, RecursionError):
        raise Invalid("Supply finite, bounded tool arguments.") from None
    if len(payload) > 65536:
        raise Invalid("Keep tool arguments within 64 KiB.")
    return payload


def _signature(tenant, user, name, arguments):
    return tenant, user, name, sha256(_payload(arguments)).digest()


def _project(value, fields):
    scalars = (str, int, float, bool, type(None))
    if type(value) in scalars and fields is None:
        return value
    if not isinstance(value, (dict, list)) or fields is None:
        raise Invalid("The tool result did not match the declared projection.")
    if type(value) is list and len(value) > 128:
        raise Invalid("Keep tool lists within 128 projected rows.")
    rows = value if type(value) is list else [value]
    if any(type(row) is not dict or any(type(row.get(field)) not in scalars for field in fields) for row in rows):
        raise Invalid("Declare only scalar fields for a model tool result.")
    result = [{field: row.get(field) for field in fields} for row in rows]
    return result if type(value) is list else result[0]


class Approvals:
    """Short-lived, one-use permits issued by an authenticated review operation."""

    def __init__(self, permission: str = "ai:approve"):
        self._permission = permission
        self._issued = {}

    def grant(self, *, user: str, tool: str, arguments: dict) -> Secret:
        """Issue a permit for these arguments from a trusted human-review handler."""
        reviewer = caller()
        if self._permission not in reviewer.permissions:
            raise Forbidden("An authorized reviewer must approve this tool call.")
        if (type(user) is not str or not user or len(user) > 255 or type(tool) is not str or len(tool) > 124):
            raise Invalid("Select a tenant user and declared tool in the review handler.")
        now = monotonic()
        self._issued = {key: value for key, value in self._issued.items() if value[0] > now}
        if len(self._issued) >= _MAX_APPROVALS:
            raise Forbidden("Review fewer concurrent high-risk tool calls.")
        value = _signature(reviewer.tenant, user, tool, arguments)
        permit = token_urlsafe(32)
        self._issued[permit] = now + 120, value
        return Secret(permit)

    def _take(self, permit, who, name, arguments):
        if type(permit) is not Secret:
            return False
        found = self._issued.get(permit.reveal())
        if found is None or found[0] <= monotonic() or found[1] != _signature(who.tenant, who.user_id, name, arguments):
            return False
        del self._issued[permit.reveal()]
        return True


class Tools:
    """A bounded, opt-in set of model tools with app auth and Guard decisions."""

    def __init__(self, app, *operations: str, origin: str, ca: Path, root: Path,
                 results: Mapping[str, Sequence[str] | None],
                 verify: Verifier | None = None, approvals: Approvals | None = None):
        self._app, self._operations, self._origin = app, operations, origin
        self._ca, self._verify, self._approvals = ca, verify, approvals
        self._guard = Guard(root, Policy(level="write"))
        # A placeholder satisfies metadata construction. It never leaves this process.
        preview = AppTools(app, operations, url=origin, ca=ca, token="configured", level="write")
        self._spec = tuple(preview.tools)
        self._marks = dict(preview._operations)
        if set(results) != set(operations):
            raise CliError("Declare one model result projection per selected operation.")
        self._results = {}
        for name, fields in results.items():
            if fields is not None and (isinstance(fields, str) or len(fields) > 32
                    or any(type(field) is not str or len(field) > 64 or not field.isidentifier() for field in fields)
                    or len(fields) != len(set(fields))):
                raise CliError("Choose up to 32 distinct model result fields.")
            self._results[f"app.{name}"] = tuple(fields) if fields is not None else None
        if any(operation.public or not operation.allow for operation in self._marks.values()):
            raise CliError("Expose only authenticated operations with an explicit permission.")

    def schemas(self) -> tuple[dict, ...]:
        """Return typed tool definitions permitted for the current caller."""
        who = caller()
        if not self._guard.operation_visible():
            return ()
        return tuple(item for item in self._spec if self._marks[item["name"]].allow in who.permissions)

    def _matches(self, who, value: str) -> bool:
        if len(value) > 16384:
            return False
        if self._verify is None:
            # The app itself only accepts fixed tokens in dev.
            allowed = self._app._tokens.get(value)
            if allowed is not None and (policy := self._app._graph.policy) is not None:
                allowed = policy.access._caller(allowed)
            return allowed == who
        try:
            found = self._verify.authenticate(value.encode("ascii"))
        except (ValueError, TypeError):
            return False
        return bool(found and found[:2] == (who.tenant, who.user_id) and set(found[2]) <= set(who.permissions))

    async def call(self, name: str, arguments: dict, *, token: Secret, permit: Secret | None = None):
        """Check a typed proposal and call the app with the same caller identity."""
        who = caller()
        use(tools=1, required=True, in_turn=True)
        _payload(arguments)
        operation = self._marks.get(name) if type(name) is str else None
        permitted = bool(operation and operation.allow in who.permissions and
                         type(token) is Secret and self._matches(who, token.reveal()))
        report = self._guard.operation_access(permitted)
        if report["decision"] != "ALLOW":
            raise Forbidden("The selected operation is unavailable to this caller.")
        if operation.method not in READ_METHODS and (self._approvals is None or not self._approvals._take(permit, who, name, arguments)):
            self._guard.finish("call_operation", {"isError": True})
            raise Forbidden("An authorized human reviewer must approve this exact command.")
        selected = AppTools(self._app, self._operations, url=self._origin, ca=self._ca,
                            token=token.reveal(), level="write")
        response = await _APP_CALLS.run(selected.call, name, arguments)
        self._guard.finish("call_operation", response)
        if response.get("isError"):
            raise Forbidden("The app refused the selected tool call. Check the operation and its input type.")
        return _project(response["value"], self._results[name])
