"""Accounts in the database: what the ready routes do, for your own unit too.

    @unit
    class Team:
        accounts: Accounts

        @command(path="/members", allow=TeamCan.MANAGE)
        async def add(self, caller: Caller, body: Credentials) -> User:
            return await self.accounts.create(caller.tenant, body.username, body.password.reveal())
"""

import asyncio
import contextlib
import secrets
import time
from collections.abc import AsyncIterator
from dataclasses import dataclass

from vector2 import _native
from vector2.accounts import passwords
from vector2.accounts.guard import Lockout
from vector2.accounts.service import FAILED, normalize
from vector2.core.errors import Conflict, Forbidden, Invalid, StartupError
from vector2.core.unit import Caller, provider
from vector2.data import batch
from vector2.data.db import Db
from vector2.data.select import Select
from vector2.data.tx import apart
from vector2.login.keys import ApiKeys
from vector2.login.membership import Membership, SignUp, User
from vector2.login.sessions import RefreshTokens
from vector2.login.settings import Login, LoginKeys, seconds
from vector2.login.signer import Signer
from vector2.login.stored import LoginUser

ACCESS_COOKIE = "__Host-access"
_REFUSED = "this refresh token is wrong, expired or used. Log in again"
# Each password hash takes about 32 MB and a tenth of a second.
_HASHES_AT_ONCE = 4


@dataclass(frozen=True, slots=True)
class Tokens:
    access_token: str
    refresh_token: str
    # Seconds until the access token stops working.
    expires_in: int


@dataclass(frozen=True, slots=True)
class Engine:
    """What the server needs to check logins before any Python runs."""

    verifier: _native.Oidc
    api_keys: _native.ApiKeys | None
    cookie: tuple[str, list[str]] | None


@provider
class Accounts:
    login: Login
    signing: LoginKeys
    db: Db
    sessions: RefreshTokens
    api_keys: ApiKeys
    memberships: list[Membership] = []

    @contextlib.asynccontextmanager
    async def _running(self, config) -> AsyncIterator[Engine]:
        login = self.login
        if len(self.memberships) > 1:
            raise StartupError("There is more than one Membership. Keep one")
        own = self.memberships[0] if self.memberships else None
        if login.sign_up and login.tenant is None and (own is None or type(own).tenant is Membership.tenant):
            raise StartupError('Login(sign_up=True) needs a tenant for new users: Login(tenant="acme"), '
                               "or a @provider class of Membership with a method tenant")
        if login.tenant is not None and own is not None and type(own).tenant is not Membership.tenant:
            raise StartupError("Login(tenant=...) and Membership.tenant both choose the tenant. Keep one")
        self._membership = own or Membership()
        self._signer = Signer(self.signing, config.flavor, config.app.name)
        self._access = seconds(login.access, "Login(access=...)", 30, 86400)
        self.refresh_seconds = seconds(login.refresh, "Login(refresh=...)", 60, 366 * 86400)
        self._lockout = Lockout()
        self._hashing = asyncio.Semaphore(_HASHES_AT_ONCE)
        self._clock = time.time
        # Its first use costs a hash, which must not show on the first unknown name.
        await asyncio.to_thread(passwords.dummy_hash)
        cookie = (ACCESS_COOKIE, list(login.origins)) if login.cookie else None
        async with contextlib.AsyncExitStack() as stack:
            keys = await stack.enter_async_context(self.api_keys._running()) if login.api_keys else None
            yield Engine(self._signer.verifier(), keys, cookie)

    # Accounts

    async def sign_up(self, username: str, password: str, invite: str = "") -> Tokens:
        """A new account that is logged in at once. `Conflict` when the name is taken."""
        if not self.login.sign_up:
            raise Forbidden("nobody can sign up here")
        new = SignUp(normalize(username), invite)
        if len(invite) > 256:
            raise Invalid("invite: at most 256 characters")
        passwords.check_policy(password)
        with apart():
            tenant = self.login.tenant
            if tenant is None:
                tenant = await self._membership.tenant(new)
            row = await self._store(tenant, new.username, password)
            return await self._start(row)

    async def create(self, tenant: str, username: str, password: str) -> User:
        """A new account made by trusted code, such as an admin's route."""
        name = normalize(username)
        passwords.check_policy(password)
        with apart():
            return _user(await self._store(tenant, name, password))

    async def log_in(self, username: str, password: str) -> Tokens:
        """Every failure is the same `Forbidden`, whether the name is unknown, the password
        is wrong or the account is locked, and each takes the time of a password hash."""
        try:
            name = normalize(username)
        except Invalid:
            name = ""
        with apart():
            row = await self._by_name(name)
            await self._check(name, row, password)
            return await self._start(row)

    async def refresh(self, refresh_token: str) -> Tokens:
        with apart():
            now = int(self._clock())
            found = await self.sessions.rotate(refresh_token, now=now)
            if found is None:
                raise Forbidden(_REFUSED)
            row = await self.db.find(LoginUser, found.session.user_id, fresh=True)
            if row is None or row.epoch != found.session.epoch:
                await self.sessions.end(found.session.id)
                raise Forbidden(_REFUSED)
            return await self._tokens(row, found.token, now)

    async def log_out(self, refresh_token: str) -> None:
        """Ends one session. Its access token works until it expires."""
        with apart():
            await self.sessions.end_of(refresh_token)

    async def log_out_all(self, caller: Caller) -> None:
        """Ends every session of the caller. API keys stay."""
        with apart():
            await self._new_epoch(await self._own(caller))

    async def change_password(self, caller: Caller, old: str, new: str) -> Tokens:
        """Ends every session, and starts a new one for this device."""
        passwords.check_policy(new)
        with apart():
            row = await self._own(caller)
            await self._check(row.username, row, old)
            row = await self._new_epoch(row, password_hash=await self._hash(new))
            return await self._start(row)

    async def user(self, caller: Caller) -> User:
        """The account of the caller."""
        with apart():
            return _user(await self._find_own(caller))

    # Helpers

    async def _hash(self, password: str) -> str:
        async with self._hashing:
            return await asyncio.to_thread(passwords.hash_password, password)

    async def _check(self, name: str, row: LoginUser | None, password: str) -> None:
        stored = row.password_hash if row is not None else passwords.dummy_hash()
        # Every path runs the hash, so the time does not tell them apart.
        async with self._hashing:
            matches = await asyncio.to_thread(passwords.verify_password, password, stored)
        locked = bool(name) and self._lockout.locked(name)
        if row is None or locked or not matches:
            if row is not None and not locked:
                self._lockout.failed(name)
            raise Forbidden(FAILED)
        self._lockout.succeeded(name)

    async def _by_name(self, name: str) -> LoginUser | None:
        return await self.db.first(Select(LoginUser).where(LoginUser.username == name)) if name else None

    async def _find_own(self, caller: Caller) -> LoginUser:
        row = await self.db.find(LoginUser, caller.user_id, fresh=True) if len(caller.user_id) <= 32 else None
        if row is None or row.tenant != caller.tenant:
            raise Forbidden("there is no such account")
        return row

    async def _own(self, caller: Caller) -> LoginUser:
        """The account of a caller who logged in: an API key may not change it."""
        if caller._limited:
            raise Forbidden("an API key cannot do this. Log in")
        return await self._find_own(caller)

    async def _store(self, tenant: str, name: str, password: str) -> LoginUser:
        if (not isinstance(tenant, str) or not tenant.strip() or len(tenant) > 256
                or any(ord(char) < 32 for char in tenant)):
            raise Invalid("a tenant has 1 to 256 characters")
        digest = await self._hash(password)
        if await self._by_name(name) is not None:
            raise Conflict("that username is taken")
        try:
            row = await self.db.add(LoginUser(id=secrets.token_hex(16), tenant=tenant, username=name,
                                              password_hash=digest))
        except Conflict:
            raise Conflict("that username is taken") from None
        try:
            with batch.caller_request(Caller(tenant, row.id)):
                await self._membership.joined(_user(row))
        except BaseException:
            await self.db.delete(row)
            raise
        return row

    async def _new_epoch(self, row: LoginUser, **changes: str) -> LoginUser:
        try:
            return await self.db.update(row, epoch=row.epoch + 1, **changes)
        except Conflict:
            raise Conflict("the account changed at the same moment. Try again") from None

    async def _start(self, row: LoginUser) -> Tokens:
        now = int(self._clock())
        token = await self.sessions.start(row, now=now, seconds=self.refresh_seconds)
        return await self._tokens(row, token, now)

    async def _tokens(self, row: LoginUser, refresh_token: str, now: int) -> Tokens:
        permissions = list(await self._membership.permissions(_user(row)))
        # Refuses names that the engine would not accept.
        Caller(row.tenant, row.id, tuple(permissions))
        access = self._signer.token(user=row.id, tenant=row.tenant, permissions=permissions, now=now,
                                    seconds=self._access)
        return Tokens(access, refresh_token, self._access)


def _user(row: LoginUser) -> User:
    return User(row.id, row.tenant, row.username)
