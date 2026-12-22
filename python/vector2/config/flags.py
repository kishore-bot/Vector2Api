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
import inspect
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


# PostgreSQL schema for overrides. One row per namespace, flag, scope and target. The
# namespace is one app or one tenant set. Row-level security hides the other namespaces.
OVERRIDES_SCHEMA = (
    "CREATE SCHEMA IF NOT EXISTS vector2_flags",
    """CREATE TABLE IF NOT EXISTS vector2_flags.overrides (
        namespace text NOT NULL CHECK (octet_length(namespace) BETWEEN 1 AND 128),
        name text NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 64),
        scope text NOT NULL CHECK (scope IN ('tenant', 'user')),
        target text NOT NULL CHECK (octet_length(target) BETWEEN 1 AND 256),
        value text NOT NULL CHECK (value IN ('true', 'false') OR value ~ '^[0-9]{1,3}$'),
        PRIMARY KEY (namespace, name, scope, target)
    )""",
    "ALTER TABLE vector2_flags.overrides ENABLE ROW LEVEL SECURITY",
    "ALTER TABLE vector2_flags.overrides FORCE ROW LEVEL SECURITY",
    "DROP POLICY IF EXISTS namespace_overrides ON vector2_flags.overrides",
    "CREATE POLICY namespace_overrides ON vector2_flags.overrides "
    "USING (namespace = NULLIF(pg_catalog.current_setting('vector2_flags.namespace', true), '')) "
    "WITH CHECK (namespace = NULLIF(pg_catalog.current_setting('vector2_flags.namespace', true), ''))",
)


async def install_overrides(db) -> None:
    """Creates the override table and its row-level security. Safe to run again."""
    for sql in OVERRIDES_SCHEMA:
        await db._run(sql, [])


def _encode(value: Value) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    return str(value)


def _decode(text: str) -> Value:
    if text in ("true", "false"):
        return text == "true"
    number = int(text)
    if number > 100:  # the table allows three digits; a percent stops at 100
        raise Invalid("a stored flag override is above 100 percent")
    return number


class PgFlagStore:
    """Overrides in PostgreSQL, kept per `namespace`. Use it with the async methods
    `acheck`, `aset` and `aclear`. The namespace is bound to each transaction, and
    row-level security (forced) keeps the other namespaces out of every query."""

    def __init__(self, db, *, namespace: str) -> None:
        if type(namespace) is not str or not 1 <= len(namespace) <= 128:
            raise ValueError("a flag namespace needs 1 to 128 characters")
        self._db = db
        self._namespace = namespace

    async def _bind(self) -> None:
        await self._db._run("SELECT pg_catalog.set_config('vector2_flags.namespace', $1, true)",
                            [self._namespace])

    async def get(self, name, scope, target):
        async with self._db.transaction():
            await self._bind()
            rows, _ = await self._db._run(
                "SELECT value FROM vector2_flags.overrides "
                "WHERE namespace = $1 AND name = $2 AND scope = $3 AND target = $4",
                [self._namespace, name, scope, target],
            )
        return _decode(rows[0]["value"]) if rows else None

    async def put(self, override: Override) -> None:
        async with self._db.transaction():
            await self._bind()
            await self._db._run(
                "INSERT INTO vector2_flags.overrides (namespace, name, scope, target, value) "
                "VALUES ($1, $2, $3, $4, $5) "
                "ON CONFLICT (namespace, name, scope, target) DO UPDATE SET value = EXCLUDED.value",
                [self._namespace, override.name, override.scope, override.target, _encode(override.value)],
            )

    async def drop(self, name, scope, target) -> None:
        async with self._db.transaction():
            await self._bind()
            await self._db._run(
                "DELETE FROM vector2_flags.overrides "
                "WHERE namespace = $1 AND name = $2 AND scope = $3 AND target = $4",
                [self._namespace, name, scope, target],
            )


async def _maybe(result):
    """A store may answer at once (memory) or through the database (PgFlagStore)."""
    return await result if inspect.isawaitable(result) else result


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

    def __init__(self, defaults: Mapping[str, Any] | None = None, *, store: Any = None,
                 on_change: Callable[[dict[str, Any]], None] | None = None) -> None:
        self._defaults = parse(defaults or {})
        self._store: Any = store or MemoryStore()
        # A store with async methods (PgFlagStore) is used through acheck, aset and aclear.
        self._async = inspect.iscoroutinefunction(getattr(self._store, "get", None))
        self._on_change = on_change

    @property
    def names(self) -> tuple[str, ...]:
        return tuple(self._defaults)

    def _sync_only(self) -> None:
        if self._async:
            raise Invalid("this flag store is async. Use acheck, aset and aclear")

    def check(self, name: str, *, user_id: str = "", tenant: str = "") -> bool:
        """Whether the flag is on for this user in this tenant. For a memory store."""
        self._sync_only()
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

    async def acheck(self, name: str, *, user_id: str = "", tenant: str = "") -> bool:
        """Like `check`, for any store: a PgFlagStore answers through the database."""
        if name not in self._defaults:
            raise Invalid(f"there is no flag {name!r}. Add it to [flags] in vector.toml")
        value = None
        if user_id:
            value = await _maybe(self._store.get(name, "user", user_id))
        if value is None and tenant:
            value = await _maybe(self._store.get(name, "tenant", tenant))
        if value is None:
            value = self._defaults[name]
        return decide(name, value, user_id)

    def set(self, name: str, scope: str, target: str, value: Value, *, actor: str) -> None:
        """Sets an override for one tenant or one user. Requires the actor's name for the change log."""
        self._sync_only()
        self._known(name, scope, target)
        self._valid_value(value, name)
        self._store.put(Override(name, scope, target, value))  # type: ignore[arg-type]
        self._changed("flag.set", name, scope, target, value, actor)

    async def aset(self, name: str, scope: str, target: str, value: Value, *, actor: str) -> None:
        """`set` for any store."""
        self._known(name, scope, target)
        self._valid_value(value, name)
        await _maybe(self._store.put(Override(name, scope, target, value)))  # type: ignore[arg-type]
        self._changed("flag.set", name, scope, target, value, actor)

    def clear(self, name: str, scope: str, target: str, *, actor: str) -> None:
        self._sync_only()
        self._known(name, scope, target)
        self._store.drop(name, scope, target)
        self._changed("flag.clear", name, scope, target, None, actor)

    async def aclear(self, name: str, scope: str, target: str, *, actor: str) -> None:
        """`clear` for any store."""
        self._known(name, scope, target)
        await _maybe(self._store.drop(name, scope, target))
        self._changed("flag.clear", name, scope, target, None, actor)

    def _valid_value(self, value: object, name: str) -> None:
        if not _valid(value):
            raise Invalid(f"an override of {name} must be true, false or a whole percent from 0 to 100")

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
        return await _active.acheck(name)
    return await _active.acheck(name, user_id=caller.user_id, tenant=caller.tenant)


__all__ = ["Flags", "MemoryStore", "Override", "PgFlagStore", "bucket", "decide", "flag",
           "install_overrides", "parse", "use"]
