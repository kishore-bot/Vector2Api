"""The ready routes: `App(Orders, SignIn)` serves them under /auth."""

from dataclasses import dataclass

from vector2.config.secret import Secret
from vector2.core.errors import Forbidden
from vector2.core.reply import Reply, Request
from vector2.core.route_limits import Rate
from vector2.core.unit import Caller, command, query, unit
from vector2.login import cookies
from vector2.login.bodies import KeyRequest
from vector2.login.accounts import Accounts
from vector2.login.answers import answer, check_origin
from vector2.login.keys import CreatedKey, KeyInfo, NewKey

# For each address that calls. A password guess is also stopped by the lockout.
GUESSES = Rate(60, per="minute")


@dataclass
class Credentials:
    username: str
    password: Secret
    # Of the authenticator app, or a recovery code. Only with two-step login.
    code: str = ""


@dataclass
class NewAccount:
    username: str
    password: Secret
    invite: str = ""


@dataclass
class RefreshBody:
    # Left out when the token is in the cookie.
    refresh_token: str = ""


@dataclass
class PasswordChange:
    old: Secret
    new: Secret


@dataclass(frozen=True, slots=True)
class Me:
    id: str
    tenant: str
    username: str
    permissions: list[str]


@unit(path="/auth")
class SignIn:
    accounts: Accounts

    @command(path="/sign-up", public=True, rate=GUESSES, mcp=False)
    async def sign_up(self, request: Request, body: NewAccount) -> Reply:
        check_origin(self.accounts, request, required=False)
        return answer(self.accounts,
                      await self.accounts.sign_up(body.username, body.password.reveal(), body.invite))

    @command(path="/login", public=True, rate=GUESSES, mcp=False)
    async def log_in(self, request: Request, body: Credentials) -> Reply:
        check_origin(self.accounts, request, required=False)
        return answer(self.accounts,
                      await self.accounts.log_in(body.username, body.password.reveal(), body.code))

    @command(path="/refresh", public=True, rate=GUESSES, mcp=False)
    async def refresh(self, request: Request, body: RefreshBody) -> Reply:
        return answer(self.accounts, await self.accounts.refresh(self._refresh_token(request, body)))

    @command(path="/logout", public=True, mcp=False)
    async def log_out(self, request: Request, body: RefreshBody) -> Reply:
        await self.accounts.log_out(self._refresh_token(request, body))
        return self._cleared()

    @command(path="/logout-all", mcp=False)
    async def log_out_all(self, caller: Caller) -> Reply:
        await self.accounts.log_out_all(caller)
        return self._cleared()

    @command(path="/password", mcp=False)
    async def change_password(self, caller: Caller, body: PasswordChange) -> Reply:
        return answer(self.accounts,
                      await self.accounts.change_password(caller, body.old.reveal(), body.new.reveal()))

    @query(path="/me", mcp=False)
    async def me(self, caller: Caller) -> Me:
        user = await self.accounts.user(caller)
        return Me(user.id, user.tenant, user.username, list(caller.permissions))

    @command(path="/keys", rate=GUESSES, mcp=False)
    async def create_key(self, caller: Caller, body: KeyRequest) -> CreatedKey:
        await self._keys_of(caller)
        new = NewKey(body.name, body.permissions, body.expires_in)
        return await self.accounts.create_key(caller, body.password.reveal(), new)

    @query(path="/keys", mcp=False)
    async def keys(self, caller: Caller) -> list[KeyInfo]:
        await self._keys_of(caller)
        return await self.accounts.api_keys.of(caller)

    @command(path="/keys/{id}", method="DELETE", mcp=False)
    async def remove_key(self, caller: Caller, id: str) -> None:
        await self._keys_of(caller)
        await self.accounts.api_keys.remove(caller, id)

    # Helpers

    async def _keys_of(self, caller: Caller) -> None:
        """Keys are managed by a user who logged in, never by a key."""
        if not self.accounts.login.api_keys:
            raise Forbidden("API keys are off. Turn them on with Login(api_keys=True)")
        if caller._limited:
            raise Forbidden("an API key cannot do this. Log in")
        await self.accounts.user(caller)

    def _refresh_token(self, request: Request, body: RefreshBody) -> str:
        if not self.accounts.login.cookie:
            return body.refresh_token
        check_origin(self.accounts, request, required=True)
        return cookies.refresh_cookie(request)

    def _cleared(self) -> Reply:
        headers = cookies.clear_cookies() if self.accounts.login.cookie else []
        return Reply(status=204, headers=tuple(headers))
