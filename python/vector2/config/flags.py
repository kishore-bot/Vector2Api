"""Feature flags: defaults in `[flags]`, per-flavor values, runtime overrides.

    # vector.toml
    [flags]
    new_search = true          # on for every caller
    beta_checkout = 25         # on for 25 of every 100 users, the same users each time

    [flavors.release.flags]
    beta_checkout = 0          # release turns it off

    # code
    if await flag("new_search"):
        ...

An override is set for one tenant or one user at runtime. A user's override
wins over the tenant's, and the tenant's wins over the default. Every change
goes to `on_change`, so the app can write it to the audit log. Percentages
use a hash of the flag name and the user id, so a user gets the same answer
every time.
"""

import hashlib
import re
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from typing import Any, Literal, Protocol

from vector2.core.errors import Invalid, StartupError

NAME = re.compile(r"[a-z][a-z0-9_]{0,63}")
MAX_FLAGS = 256
SCOPES = ("tenant", "user")
Value = bool | int


@dataclass(frozen=True, slots=True)
class Override:
    name: str
    scope: Literal["tenant", "user"]
    target: str
    value: Value


class FlagStore(Protocol):
    """Where overrides live. `get` returns None when there is no override."""

    def get(self, name: str, scope: str, target: str) -> Value | None: ...
    def put(self, override: Override) -> None: ...
    def drop(self, name: str, scope: str, target: str) -> None: ...


class MemoryStore:
    """Overrides in memory. Lost on restart: use it for tests and single runs."""

    def __init__(self) -> None:
        self._values: dict[tuple[str, str, str], Value] = {}

    def get(self, name, scope, target):
        return self._values.get((name, scope, target))

    def put(self, override: Override) -> None:
        self._values[(override.name, override.scope, override.target)] = override.value

    def drop(self, name, scope, target):
        self._values.pop((name, scope, target), None)


def parse(values: Mapping[str, Any]) -> dict[str, Value]:
    """The `[flags]` table, checked. Each value is true, false, or a percent 0 to 100."""
    if len(values) > MAX_FLAGS:
        raise StartupError(f"[flags] has more than {MAX_FLAGS} flags")
    found: dict[str, Value] = {}
    for name, value in values.items():
        if not isinstance(name, str) or not NAME.fullmatch(name):
            raise StartupError(f"[flags] {name!r}: use lower case letters, digits and _, starting with a letter")
        found[name] = _checked(value, f"[flags].{name}")
    return found


def _valid(value: object) -> bool:
    return isinstance(value, bool) or (type(value) is int and 0 <= value <= 100)


def _checked(value: object, where: str) -> Value:
    if _valid(value):
        return value  # type: ignore[return-value]
    raise StartupError(f"{where} must be true, false or a whole percent from 0 to 100")


def bucket(name: str, user_id: str) -> int:
    """A number from 0 to 99 that is fixed for one user and one flag."""
    digest = hashlib.sha256(f"{name}\0{user_id}".encode("utf-8")).digest()
    return int.from_bytes(digest[:8], "big") % 100


def decide(name: str, value: Value, user_id: str) -> bool:
    if isinstance(value, bool):
        return value
    if value == 0:
        return False
    if value == 100:
        return True  # absolute, also for a public caller with no user id
    return bool(user_id) and bucket(name, user_id) < value


class Flags:
    """The flags of one app. Build it with `Flags(config.raw("flags"))`."""

    def __init__(self, defaults: Mapping[str, Any] | None = None, *, store: FlagStore | None = None,
                 on_change: Callable[[dict[str, Any]], None] | None = None) -> None:
        self._defaults = parse(defaults or {})
        self._store: FlagStore = store or MemoryStore()
        self._on_change = on_change

    @property
    def names(self) -> tuple[str, ...]:
        return tuple(self._defaults)

    def check(self, name: str, *, user_id: str = "", tenant: str = "") -> bool:
        """Whether the flag is on for this user in this tenant."""
        if name not in self._defaults:
            raise Invalid(f"there is no flag {name!r}. Add it to [flags] in vector.toml")
        value = None
        if user_id:
            value = self._store.get(name, "user", user_id)
        if value is None and tenant:
            value = self._store.get(name, "tenant", tenant)
        if value is None:
            value = self._defaults[name]
        return decide(name, value, user_id)

    def set(self, name: str, scope: str, target: str, value: Value, *, actor: str) -> None:
        """Sets an override for one tenant or one user. Requires the actor's name for the change log."""
        self._known(name, scope, target)
        if not _valid(value):
            raise Invalid(f"an override of {name} must be true, false or a whole percent from 0 to 100")
        self._store.put(Override(name, scope, target, value))  # type: ignore[arg-type]
        self._changed("flag.set", name, scope, target, value, actor)

    def clear(self, name: str, scope: str, target: str, *, actor: str) -> None:
        self._known(name, scope, target)
        self._store.drop(name, scope, target)
        self._changed("flag.clear", name, scope, target, None, actor)

    def _known(self, name: str, scope: str, target: str) -> None:
        if name not in self._defaults:
            raise Invalid(f"there is no flag {name!r}")
        if scope not in SCOPES:
            raise Invalid(f"scope is one of {', '.join(SCOPES)}, not {scope!r}")
        if not isinstance(target, str) or not target.strip() or len(target) > 256:
            raise Invalid("an override needs a tenant or user id of 1 to 256 characters")

    def _changed(self, action: str, name: str, scope: str, target: str, value: Value | None, actor: str) -> None:
        if self._on_change is not None:
            self._on_change({"action": action, "flag": name, "scope": scope, "target": target,
                             "value": value, "actor": actor})


_active: Flags | None = None


def use(flags: Flags | None) -> None:
    """Makes `flags` the one that `flag(name)` reads. The app calls this at start."""
    global _active
    _active = flags


async def flag(name: str) -> bool:
    """Whether the flag is on for the caller of the current request."""
    from vector2.data import batch

    if _active is None:
        raise StartupError("no flags are set up. Create Flags(config.raw('flags')) and call flags.use(...)")
    req = batch.request()
    caller = req.caller if req else None
    # Public operations have no caller: only the defaults apply there.
    if caller is None:
        return _active.check(name)
    return _active.check(name, user_id=caller.user_id, tenant=caller.tenant)


__all__ = ["Flags", "MemoryStore", "Override", "bucket", "decide", "flag", "parse", "use"]
