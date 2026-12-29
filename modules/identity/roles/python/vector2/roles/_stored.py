"""Stored roles: the calls of `Access`. Declarations only; the work and every check
are in Rust, in the module `roles`.

- Every call needs `AccessCan.MANAGE`, asked in the database at that moment, and a
  request of a known user. An API key and background work cannot call them.
- Nobody gives, changes or takes more than they have, and nobody gives it for longer
  than they have it.
- A tenant that has a stored admin keeps one, also when two admins remove each
  other at the same moment. An admin role that ends does not count as that one.
- Each change is written to `v2_access_log` in the same transaction. It is a
  transaction of its own: it stays when the handler fails afterwards. On SQLite it
  answers 503 after a `@db` call of the same command, so change roles first.
- This worker sees a change at once, the others after `refresh` seconds. While the
  database cannot be read, everybody gets a 503 after twice that time.
- With stored roles, a job keeps a role of the code by its name only while the
  user has that role stored.
"""

import inspect
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta

from vector2 import _engine, _loop
from vector2.errors import Invalid, StartupError

_EPOCH = datetime(1970, 1, 1, tzinfo=UTC)

__all__ = ["Calls", "RoleInfo", "StoredRoles", "ask"]


@dataclass(frozen=True, slots=True)
class RoleInfo:
    name: str
    permissions: list[str]
    #: Written in the code, so it cannot be changed here.
    fixed: bool


class StoredRoles:
    """Keeps roles in the app's database. `refresh` is how often the workers look
    for changes, in seconds. Make the tables with `vector2 migrate`."""

    __vector_stored__ = True

    def __init__(self, *, refresh: float = 5):
        if isinstance(refresh, bool) or not isinstance(refresh, int | float) or not 1 <= refresh <= 300:
            raise StartupError("StoredRoles(refresh=...) is from 1 to 300 seconds")
        self.refresh = refresh


async def ask(service: str, args: tuple[object, ...], returns: type | None = None) -> object:
    """Asks the module for the asker of the running request."""
    reply = _engine.module_ask(service, (_loop.asker.get(), *args), returns, "")
    if inspect.isawaitable(reply):
        reply = await reply
    return reply


class Calls:
    """What `Access` can do with stored roles. A role is the name of a stored role,
    or a class of the code."""

    def _name(self, role: str | type) -> str:
        if not isinstance(role, type):
            return role
        if role not in self.roles:
            raise StartupError(f"{role.__name__} is not in Access(roles=...)")
        return role.name

    async def add_role(self, name: str, permissions: Sequence[str]) -> RoleInfo:
        """A new role of the tenant. `Conflict` when the name is taken."""
        return await ask("roles.add_role/1", (name, list(permissions)), RoleInfo)

    async def change_role(self, name: str, permissions: Sequence[str]) -> RoleInfo:
        return await ask("roles.change_role/1", (name, list(permissions)), RoleInfo)

    async def remove_role(self, name: str) -> None:
        """Removes a stored role, also from everybody who has it."""
        await ask("roles.remove_role/1", (name,))

    async def give(self, user_id: str, role: str | type, *, until: datetime | None = None) -> None:
        """Gives a role, with `until` only up to that moment. Giving it again moves the
        end: without `until` it has none any more."""
        if until is not None and (not isinstance(until, datetime) or until.tzinfo is None):
            raise Invalid("until: use a datetime with a time zone")
        ends = None if until is None else (until - _EPOCH) // timedelta(microseconds=1)
        await ask("roles.give/1", (user_id, self._name(role), ends))

    async def take(self, user_id: str, role: str | type) -> None:
        await ask("roles.take/1", (user_id, self._name(role)))

    async def members(self, role: str | type) -> list[str]:
        """The users that have the role."""
        return await ask("roles.members/1", (self._name(role),), list[str])

    async def list_roles(self) -> list[RoleInfo]:
        """The roles of the code and of the tenant."""
        return await ask("roles.roles/1", (), list[RoleInfo])

    async def roles_of(self, user_id: str) -> list[str]:
        return await ask("roles.roles_of/1", (user_id,), list[str])

    async def ends(self, user_id: str, role: str | type) -> datetime | None:
        """When a role that this user has ends. None: it has no end, or they do not
        have it."""
        micros = await ask("roles.ends/1", (user_id, self._name(role)), int | None)
        return None if micros is None else _EPOCH + timedelta(microseconds=micros)

    async def first_admin(self, tenant: str, user_id: str, role: type) -> None:
        """The first admin of a tenant, for code that you trust, such as a sign-up.
        It asks for no permission, so never let a client choose the values. It works
        only while the tenant has no admin, and not in `@on_start`, which runs
        before the stored roles are loaded."""
        await ask("roles.first_admin/1", (tenant, user_id, self._name(role)))

    async def forget_user(self, user_id: str, tenant: str | None = None) -> None:
        """Takes every stored role from a user who is gone, for apps whose users come
        from outside (with `login` this happens by itself). In a request it needs
        `AccessCan.MANAGE` and keeps the tenant's last admin. Outside a request,
        name the tenant; never let a client choose the values."""
        await ask("roles.forget_user/1", (tenant, user_id))
