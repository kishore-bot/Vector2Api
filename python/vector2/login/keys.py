"""API keys for scripts and other servers. A key acts for the user who made it, with at most
the permissions it was given, and never with more than that user has now: what
`Membership.permissions` and the roles say at the last read.

Every worker keeps the keys in memory, so the engine checks them before any Python. A change
counts at once in the worker that made it, and in the others after `refresh` seconds. When
the database cannot be read for twice that time, keys get a 503."""

import asyncio
import contextlib
import hashlib
import logging
import secrets
import time
from collections.abc import AsyncIterator, Awaitable, Callable
from dataclasses import dataclass, field

from vector2 import _native
from vector2.core.errors import Conflict, DatabaseError, DeadlineExceeded, Invalid, NotFound, Unavailable
from vector2.core.unit import Caller, provider
from vector2.data.db import Db
from vector2.data.select import Select
from vector2.data.tx import Contended, apart
from vector2.login.membership import User
from vector2.login.settings import seconds
from vector2.login.stored import LoginKey, LoginMark, LoginUser

log = logging.getLogger("vector2.login")
MOST_KEYS = 20
_MARK = "keys"
_PART = 1000


@dataclass
class NewKey:
    name: str
    permissions: list[str] = field(default_factory=list)
    # Such as "90d". Empty: it works until it is removed.
    expires_in: str = ""


@dataclass(frozen=True, slots=True)
class KeyInfo:
    id: str
    name: str
    permissions: list[str]
    # Seconds since 1970. 0: it does not expire.
    expires: int


@dataclass(frozen=True, slots=True)
class CreatedKey:
    # Shown only now. Only its hash is stored.
    key: str
    info: KeyInfo


def _info(row: LoginKey) -> KeyInfo:
    return KeyInfo(row.id, row.name, row.permissions.split(), row.expires)


@provider
class ApiKeys:
    db: Db
    refresh = 5.0

    @contextlib.asynccontextmanager
    async def _running(self, permissions_of: Callable[[User], Awaitable[list[str]]],
                       *, reread: bool) -> AsyncIterator[_native.ApiKeys]:
        """With `reread` the app chooses permissions, which can change without a change of a
        key: then each read asks again."""
        self._permissions_of, self._reread = permissions_of, reread
        self._table = _native.ApiKeys()
        # An older read must not finish after a newer one and bring a removed key back.
        self._reading = asyncio.Lock()
        self._number: int | None = None
        try:
            if await self.db.find(LoginMark, _MARK, fresh=True) is None:
                with contextlib.suppress(Conflict):  # another worker was first
                    await self.db.add(LoginMark(id=_MARK, number=0))
            await self._read()
        except Exception as error:
            error.add_note("while reading the API keys. Make their tables with `vector db migrate`")
            raise
        task = asyncio.create_task(self._keep_reading())
        try:
            yield self._table
        finally:
            task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await task

    async def _keep_reading(self) -> None:
        failed = False
        while True:
            await asyncio.sleep(self.refresh)
            try:
                async with asyncio.timeout(self.refresh + 5):
                    await self._read()
                failed = False
            except Exception as error:  # noqa: BLE001 - tried again until the app stops
                if not failed:
                    log.error("the API keys cannot be read (%s: %s). Keys get a 503 in %g s",
                              type(error).__name__, error, self.refresh)
                failed = True

    async def _read(self) -> None:
        """Takes over the stored keys when the counter moved."""
        async with self._reading:
            await self._load()

    async def _load(self) -> None:
        clock = asyncio.get_running_loop().time
        began = clock()
        # Read first: a change during the next reads is then seen the next time.
        mark = await self.db.find(LoginMark, _MARK, fresh=True)
        number = None if mark is None else mark.number
        rows = None
        if self._reread or number != self._number:
            rows = await self._with_owners(await self._all())
        left = max(self.refresh, 2 * self.refresh - (clock() - began))
        if rows is None:
            self._table.keep(left)
            return
        self._table.replace(rows, left)
        self._number = number

    async def _with_owners(self, keys: list[LoginKey]) -> list[tuple]:
        """The rows of the engine, with what each owner has now. A key without its owner is left out."""
        ids = list(dict.fromkeys(key.user_id for key in keys))
        users: list[LoginUser] = []
        for at in range(0, len(ids), _PART):
            users += await self.db.all(Select(LoginUser).where(LoginUser.id.in_(ids[at:at + _PART])).limit(_PART))
        owners = {}
        for user in users:
            try:
                permissions = await self._permissions_of(User(user.id, user.tenant, user.username))
            except (DatabaseError, DeadlineExceeded, Unavailable, Contended, OSError):
                raise
            except Exception:  # one bad answer must not stop the keys of everybody
                log.exception("Membership.permissions failed for user %r, so their API keys are off", user.id)
                continue
            owners[user.id] = (user.tenant, permissions)
        return [(key.digest, key.tenant, key.user_id, owners[key.user_id][1], key.permissions.split(), key.expires)
                for key in keys if key.user_id in owners and owners[key.user_id][0] == key.tenant]

    async def _all(self) -> list[LoginKey]:
        found: list[LoginKey] = []
        while True:
            after = (LoginKey.id > found[-1].id,) if found else ()
            rows = await self.db.all(Select(LoginKey).where(*after).order(LoginKey.id.asc()).limit(_PART))
            found += rows
            if len(rows) < _PART:
                return found

    async def _changed(self) -> None:
        await self.db.change(LoginMark, _MARK, LoginMark.number.increment(1))
        await self._read()

    async def create(self, caller: Caller, new: NewKey) -> CreatedKey:
        name = new.name.strip()
        if not 1 <= len(name) <= 64:
            raise Invalid("name: 1 to 64 characters")
        wanted = sorted(set(new.permissions))
        if len(wanted) > 64 or not all(caller.can(permission) for permission in wanted):
            raise Invalid("permissions: only those that you have yourself, at most 64")
        expires = 0
        if new.expires_in:
            try:
                expires = int(time.time()) + seconds(new.expires_in, "expires_in", 60, 3660 * 86400)
            except Exception as error:
                raise Invalid(str(error)) from None
        key = "vk_" + secrets.token_urlsafe(32)
        row = LoginKey(id=secrets.token_hex(16), digest=hashlib.sha256(key.encode("ascii")).hexdigest(),
                       tenant=caller.tenant, user_id=caller.user_id, name=name,
                       permissions=" ".join(wanted), expires=expires)
        if len(row.permissions) > 4096:
            raise Invalid("these permission names are too long for one key")
        with apart():
            if len(await self._rows(caller)) >= MOST_KEYS:
                raise Conflict(f"a user has at most {MOST_KEYS} keys. Remove one first")
            await self.db.add(row)
            await self._changed()
        return CreatedKey(key, _info(row))

    async def of(self, caller: Caller) -> list[KeyInfo]:
        """The keys of the caller."""
        return [_info(row) for row in await self._rows(caller)]

    async def remove(self, caller: Caller, id: str) -> None:
        with apart():
            row = await self.db.find(LoginKey, id, fresh=True) if len(id) <= 32 else None
            if row is None or (row.tenant, row.user_id) != (caller.tenant, caller.user_id):
                raise NotFound("there is no such key")
            await self.db.delete(row)
            await self._changed()

    async def _rows(self, caller: Caller) -> list[LoginKey]:
        mine = Select(LoginKey).where(LoginKey.tenant == caller.tenant, LoginKey.user_id == caller.user_id)
        return await self.db.all(mine.order(LoginKey.id.asc()).limit(MOST_KEYS + 1))
