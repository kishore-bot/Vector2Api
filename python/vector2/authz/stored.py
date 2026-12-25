"""Roles in the database, so admins can add them and give them out while the app runs.

    Access(roles=[Staff, Admin], stored=StoredRoles(refresh=5))

    @command(allow=AccessCan.MANAGE)
    async def add(self, body: NewRole) -> RoleInfo:
        return await self.access.add_role(body.name, body.permissions)

The permissions stay in the code. Only their names, the roles and who has them
are stored, per tenant. Every worker keeps the roles in memory, so a request
needs no query. Each change adds one to a counter, which every worker reads
every `refresh` seconds. A change counts at once in the worker that made it, and
in the others at the next read. When the database cannot be read for longer than
twice that time, callers get a 503: a role that was taken away must not work on.

All changes run one after the other, behind the lock of the counter's row. So
two admins cannot remove each other at the same moment. Every change is
written to `access_log` in the same transaction.
"""

import asyncio
import contextlib
import logging
from collections.abc import AsyncIterator, Iterable
from dataclasses import dataclass
from datetime import datetime
from typing import TYPE_CHECKING, Annotated, Any

from vector2.authz.roles import ROLE_NAME, AccessCan, Role
from vector2.core.errors import Conflict, Forbidden, Invalid, NotFound, StartupError
from vector2.core.unit import Caller, MaxLen
from vector2.data import batch
from vector2.data.model import Model, Ref, key, now
from vector2.data.select import Select
from vector2.data.tenant import unscoped
from vector2.data.tx import register_after_commit

if TYPE_CHECKING:
    from vector2.authz.roles import Access
    from vector2.data.db import Db

log = logging.getLogger("vector2.access")
_PART = 1000
_MARK = "roles"


class AccessChange(Model, table="access_changes"):
    """One row. Its number goes up with every change, and its lock puts changes in order."""

    id: Annotated[str, MaxLen(16)] = key()
    number: int


class AccessRole(Model, table="access_roles", tenant=True, unique=[("name",)]):
    id: int = key()
    tenant_id: Annotated[str, MaxLen(256)]
    name: Annotated[str, MaxLen(64)]


class AccessGrant(Model, table="access_grants", tenant=True, unique=[("role_id", "permission")]):
    id: int = key()
    tenant_id: Annotated[str, MaxLen(256)]
    role_id: Annotated[int, Ref(AccessRole)]
    permission: Annotated[str, MaxLen(256)]


class AccessMember(Model, table="access_members", tenant=True, unique=[("user_id", "role")]):
    """A user has a role: a stored one, or one of the code. Both by name."""

    id: int = key()
    tenant_id: Annotated[str, MaxLen(256)]
    user_id: Annotated[str, MaxLen(256)]
    role: Annotated[str, MaxLen(64)]


class AccessEntry(Model, table="access_log", tenant=True):
    """One change of the roles: who did what."""

    id: int = key()
    tenant_id: Annotated[str, MaxLen(256)]
    at: datetime = now()
    actor: Annotated[str, MaxLen(256)]
    action: Annotated[str, MaxLen(32)]
    role: Annotated[str, MaxLen(64)]
    # The user, or the permissions of the role.
    detail: Annotated[str, MaxLen(4096)]


MODELS = (AccessChange, AccessRole, AccessGrant, AccessMember, AccessEntry)


@dataclass(frozen=True, slots=True)
class RoleInfo:
    name: str
    permissions: list[str]
    # Written in the code, so it cannot be changed here.
    fixed: bool


async def _every(db: "Db", model: type[Any], *conditions: Any) -> list[Any]:
    """All rows, read in parts by their key."""
    found: list[Any] = []
    while True:
        after = (model.id > found[-1].id,) if found else ()
        rows = await db.all(Select(model).where(*conditions, *after).order(model.id.asc()).limit(_PART))
        found += rows
        if len(rows) < _PART:
            return found


class StoredRoles:
    """Keeps roles in the app's database. `refresh` is how often the workers look for
    changes, in seconds. Make the tables with `vector db migrate`, or in tests with
    `db.create_tables(*StoredRoles.models)`."""

    models = MODELS

    def __init__(self, *, refresh: float = 5):
        if isinstance(refresh, bool) or not isinstance(refresh, int | float) or not 0.1 <= refresh <= 300:
            raise StartupError("StoredRoles(refresh=...) is from 0.1 to 300 seconds")
        self.refresh = float(refresh)
        self._db: Db | None = None

    # In every worker

    @contextlib.asynccontextmanager
    async def _running(self, access: "Access", db: "Db", table: Any,
                       named: list[tuple[str, list[str]]]) -> AsyncIterator[None]:
        self._access, self._db, self._table, self._named = access, db, table, named
        self._number: int | None = None
        self._wake = asyncio.Event()
        self._warned: set[str] = set()
        try:
            if await db.find(AccessChange, _MARK, fresh=True) is None:
                with contextlib.suppress(Conflict):  # another worker was first
                    await db.add(AccessChange(id=_MARK, number=0))
            await self._read()
        except Exception as error:
            error.add_note("while reading the stored roles. Make their tables with `vector db migrate`")
            raise
        task = asyncio.create_task(self._keep_reading())
        try:
            yield
        finally:
            task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await task
            self._db = None

    async def _keep_reading(self) -> None:
        failed = False
        while True:
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(self._wake.wait(), self.refresh)
            self._wake.clear()
            try:
                async with asyncio.timeout(self.refresh + 5):
                    await self._read()
                if failed:
                    log.warning("the stored roles can be read again")
                failed = False
            except Exception as error:  # noqa: BLE001 - tried again until the app stops
                if not failed:
                    log.error("the stored roles cannot be read (%s: %s). Callers get a 503 in %g s",
                              type(error).__name__, error, self.refresh)
                failed = True

    async def _read(self) -> None:
        """Takes over the stored roles when the counter moved."""
        db = self._db
        assert db is not None
        clock = asyncio.get_running_loop().time
        began = clock()

        def left() -> float:
            return max(self.refresh, 2 * self.refresh - (clock() - began))

        # Read first: a change during the next reads is then seen the next time.
        mark = await db.find(AccessChange, _MARK, fresh=True)
        if mark is not None and mark.number == self._number:
            self._table.keep(left())
            return
        with unscoped():
            roles = {(row.tenant_id, row.name): row.id for row in await _every(db, AccessRole)}
            grants: dict[int, set[str]] = {}
            for row in await _every(db, AccessGrant):
                grants.setdefault(row.role_id, set()).add(row.permission)
            people: dict[tuple[str, str], set[str]] = {}
            for row in await _every(db, AccessMember):
                people.setdefault((row.tenant_id, row.user_id), set()).update(
                    self._of_code(row.role) or self._known_only(grants.get(roles.get((row.tenant_id, row.role)), ()))
                )
        sets: dict[frozenset[str], int] = {}
        members = [(tenant, user, sets.setdefault(frozenset(names), len(sets)))
                   for (tenant, user), names in people.items()]
        self._table.replace(self._named, [sorted(names) for names in sets], members, left())
        self._number = None if mark is None else mark.number

    def _of_code(self, role: str) -> list[str]:
        found = self._access._named.get(role)
        return [] if found is None else [str(name) for name in found.permissions]

    def _known_only(self, permissions: Iterable[str]) -> list[str]:
        """A name in the database that the code does not know allows nothing."""
        known = []
        for name in permissions:
            if name in self._access._known:
                known.append(name)
            elif name not in self._warned:
                self._warned.add(name)
                log.warning("a stored role has the permission %r, which this app does not know. It is left out", name)
        return known

    # For one user, from the database

    async def _grants_of(self, roles: Iterable[str]) -> dict[str, set[str]]:
        """The permissions of these roles of the tenant. A role that is not there is left out."""
        db = self._open()
        names = set(roles)
        found = {name: set(self._of_code(name)) for name in names if name in self._access._named}
        if stored := sorted(names - found.keys()):
            rows = await _every(db, AccessRole, AccessRole.name.in_(stored))
            found |= {row.name: set() for row in rows}
            if rows:
                by_id = {row.id: row.name for row in rows}
                for grant in await _every(db, AccessGrant, AccessGrant.role_id.in_(list(by_id))):
                    found[by_id[grant.role_id]].update(self._known_only([grant.permission]))
        return found

    async def _now(self, caller: Caller) -> set[str]:
        """What the caller may do right now: the token, and the roles in the database."""
        claims = caller.permissions if caller._claims is None else caller._claims
        roles = [row.role for row in await _every(self._open(), AccessMember, AccessMember.user_id == caller.user_id)]
        given = await self._grants_of([*roles, *(name for name in claims if name in self._access._named)])
        found = set(claims).union(*given.values())
        # An API key never does more than what it was made with.
        return found & set(caller.permissions) if caller._limited else found

    def _open(self) -> "Db":
        if self._db is None:
            raise StartupError("Start the app before using its stored roles")
        return self._db

    # For admins

    @contextlib.asynccontextmanager
    async def _change(self) -> AsyncIterator[tuple["Db", Caller, set[str]]]:
        """A transaction that no other change of roles overlaps, with what the admin may do
        now, read after the lock."""
        caller, db = self._caller(), self._open()
        async with self._locked(db):
            mine = await self._now(caller)
            if AccessCan.MANAGE not in mine:
                raise Forbidden("changing roles needs the permission access:manage")
            had = await self._has_admin()
            yield db, caller, mine
            if had and not await self._has_admin():
                raise Conflict("this would leave the tenant without an admin. Make another one first")
        register_after_commit(self._wake.set)

    @contextlib.asynccontextmanager
    async def _locked(self, db: "Db") -> AsyncIterator[None]:
        if getattr(db, "_holder", None) is asyncio.current_task():
            # MySQL would go on reading what it saw before the lock.
            raise TypeError("change roles outside of db.transaction()")
        async with db.transaction():
            await db.change(AccessChange, _MARK, AccessChange.number.increment())
            yield

    def _caller(self) -> Caller:
        request = batch.request()
        if request is None or request.caller is None or not request.caller.user_id:
            raise Forbidden("changing roles needs a request of a known user")
        return request.caller

    async def _has_admin(self) -> bool:
        """Whether a user of the tenant can manage roles. Roles in tokens are not known here."""
        db = self._open()
        names = [name for name, role in self._access._named.items() if AccessCan.MANAGE in role.permissions]
        grants = await _every(db, AccessGrant, AccessGrant.permission == str(AccessCan.MANAGE))
        if grants:
            rows = await _every(db, AccessRole, AccessRole.id.in_([grant.role_id for grant in grants]))
            names += [row.name for row in rows]
        return bool(names) and await db.first(Select(AccessMember).where(AccessMember.role.in_(names))) is not None

    def _checked(self, permissions: Iterable[str]) -> set[str]:
        names = [permissions] if isinstance(permissions, str) else list(permissions)
        if not names:
            raise Invalid("permissions: a role needs at least one")
        for name in names:
            if name not in self._access._known:
                raise Invalid(f"permissions: there is no permission {str(name)[:256]!r}")
        return {str(name) for name in names}

    def _name(self, role: object) -> str:
        if isinstance(role, type) and issubclass(role, Role):
            if self._access._named.get(role.name) is not role:
                raise StartupError(f"{role.__name__} is not in Access(roles=...)")
            return role.name
        if not isinstance(role, str) or not ROLE_NAME.fullmatch(role):
            raise Invalid("role: use 1 to 64 letters a-z, digits and -")
        return role

    def _new_name(self, name: object) -> str:
        name = self._name(name)
        if name in self._access._named or name in self._access._known:
            raise Conflict(f"the role {name} is part of the code. Take another name")
        return name

    async def _stored(self, name: str) -> tuple[AccessRole, set[str]]:
        """A stored role, with all of its grants, also those that the code does not know any more."""
        db = self._open()
        row = await db.first(Select(AccessRole).where(AccessRole.name == name))
        if row is None:
            raise NotFound(f"there is no stored role {name}")
        return row, {grant.permission for grant in await _every(db, AccessGrant, AccessGrant.role_id == row.id)}

    @staticmethod
    def _within(mine: set[str], permissions: Iterable[str]) -> None:
        """Nobody can hand out, or change, more than they have."""
        if more := sorted(set(permissions) - mine):
            raise Forbidden(f"you do not have {', '.join(more[:5])} yourself")

    async def _write(self, db: "Db", actor: str, action: str, role: str, detail: str) -> None:
        await db.add(AccessEntry(actor=actor, action=action, role=role, detail=detail[:4096]))

    async def _grant(self, db: "Db", role: AccessRole, permissions: set[str]) -> None:
        await db.add_all([AccessGrant(role_id=role.id, permission=name) for name in sorted(permissions)])

    async def _add_role(self, name: str, permissions: Iterable[str]) -> RoleInfo:
        name, wanted = self._new_name(name), self._checked(permissions)
        async with self._change() as (db, caller, mine):
            self._within(mine, wanted)
            if await db.first(Select(AccessRole).where(AccessRole.name == name)) is not None:
                raise Conflict(f"there is a role {name} already")
            await self._grant(db, await db.add(AccessRole(name=name)), wanted)
            await self._write(db, caller.user_id, "add role", name, " ".join(sorted(wanted)))
        return RoleInfo(name, sorted(wanted), False)

    async def _change_role(self, name: str, permissions: Iterable[str]) -> RoleInfo:
        name, wanted = self._new_name(name), self._checked(permissions)
        async with self._change() as (db, caller, mine):
            role, old = await self._stored(name)
            self._within(mine, wanted | set(self._known_only(old)))
            for grant in await _every(db, AccessGrant, AccessGrant.role_id == role.id):
                if grant.permission not in wanted:
                    await db.delete(grant)
            if new := wanted - old:
                await self._grant(db, role, new)
            await self._write(db, caller.user_id, "change role", name, " ".join(sorted(wanted)))
        return RoleInfo(name, sorted(wanted), False)

    async def _remove_role(self, name: str) -> None:
        name = self._new_name(name)
        async with self._change() as (db, caller, mine):
            role, old = await self._stored(name)
            self._within(mine, self._known_only(old))
            for row in [*await _every(db, AccessMember, AccessMember.role == name),
                        *await _every(db, AccessGrant, AccessGrant.role_id == role.id), role]:
                await db.delete(row)
            await self._write(db, caller.user_id, "remove role", name, " ".join(sorted(old)))

    def _user(self, user_id: object) -> str:
        if not isinstance(user_id, str) or not user_id.strip() or len(user_id) > 256:
            raise Invalid("user_id: use 1 to 256 characters")
        return user_id

    async def _permissions_of(self, name: str) -> set[str]:
        return set(self._of_code(name)) if name in self._access._named else set(
            self._known_only((await self._stored(name))[1]))

    async def _give(self, user_id: str, role: str | type[Role]) -> None:
        user_id, name = self._user(user_id), self._name(role)
        async with self._change() as (db, caller, mine):
            self._within(mine, await self._permissions_of(name))
            has = Select(AccessMember).where(AccessMember.user_id == user_id, AccessMember.role == name)
            if await db.first(has) is None:
                await db.add(AccessMember(user_id=user_id, role=name))
                await self._write(db, caller.user_id, "give", name, user_id)

    async def _take(self, user_id: str, role: str | type[Role]) -> None:
        user_id, name = self._user(user_id), self._name(role)
        async with self._change() as (db, caller, mine):
            has = Select(AccessMember).where(AccessMember.user_id == user_id, AccessMember.role == name)
            row = await db.first(has)
            if row is None:
                raise NotFound(f"this user does not have the role {name}")
            self._within(mine, (await self._grants_of([name])).get(name, ()))
            await db.delete(row)
            await self._write(db, caller.user_id, "take", name, user_id)

    async def _reader(self) -> "Db":
        if AccessCan.MANAGE not in await self._now(self._caller()):
            raise Forbidden("reading roles needs the permission access:manage")
        return self._open()

    async def _list_roles(self) -> list[RoleInfo]:
        db = await self._reader()
        names = {row.id: row.name for row in await _every(db, AccessRole)}
        found: dict[str, list[str]] = {name: [] for name in names.values()}
        for grant in await _every(db, AccessGrant):
            if grant.role_id in names:
                found[names[grant.role_id]].append(grant.permission)
        fixed = [RoleInfo(role.name, sorted(map(str, role.permissions)), True) for role in self._access.roles]
        return fixed + [RoleInfo(name, sorted(self._known_only(found[name])), False) for name in sorted(found)]

    async def _roles_of(self, user_id: str) -> list[str]:
        db = await self._reader()
        return sorted(row.role for row in await _every(db, AccessMember, AccessMember.user_id == self._user(user_id)))

    async def _first_admin(self, tenant: str, user_id: str, role: type[Role]) -> None:
        user_id, name = self._user(user_id), self._name(role)
        if AccessCan.MANAGE not in self._of_code(name):
            raise Invalid("role: the first admin needs a role of the code with AccessCan.MANAGE")
        db = self._open()
        with batch.caller_request(Caller(tenant, user_id)):
            async with self._locked(db):
                if await self._has_admin():
                    raise Conflict("this tenant has an admin already")
                await db.add(AccessMember(user_id=user_id, role=name))
                await self._write(db, user_id, "first admin", name, user_id)
        register_after_commit(self._wake.set)


__all__ = ["MODELS", "AccessEntry", "RoleInfo", "StoredRoles"]
