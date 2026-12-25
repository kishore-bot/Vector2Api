"""Ready routes for passkeys: `App(SignIn, PasskeySignIn)`, with `Login(passkeys=...)`."""

from vector2.core.reply import Reply, Request
from vector2.core.unit import Caller, command, query, unit
from vector2.login.accounts import Accounts
from vector2.login.answers import answer, check_origin
from vector2.login.passkeys import Challenge, NewPasskey, PasskeyInfo, PasskeyLogin
from vector2.login.routes import GUESSES
from vector2.login.totp_routes import Password


@unit(path="/auth/passkeys")
class PasskeySignIn:
    accounts: Accounts

    @command(path="/options", mcp=False)
    async def options(self, caller: Caller, body: Password) -> Challenge:
        return await self.accounts.new_passkey(caller, body.password.reveal())

    @command(path="/", mcp=False)
    async def add(self, caller: Caller, body: NewPasskey) -> PasskeyInfo:
        return await self.accounts.add_passkey(caller, body)

    @query(path="/", mcp=False)
    async def all(self, caller: Caller) -> list[PasskeyInfo]:
        return await self.accounts.list_passkeys(caller)

    @command(path="/{id}", method="DELETE", mcp=False)
    async def remove(self, caller: Caller, id: str) -> None:
        await self.accounts.remove_passkey(caller, id)

    @command(path="/login/options", public=True, rate=GUESSES, mcp=False)
    async def login_options(self) -> Challenge:
        return await self.accounts.passkey_challenge()

    @command(path="/login", public=True, rate=GUESSES, mcp=False)
    async def log_in(self, request: Request, body: PasskeyLogin) -> Reply:
        check_origin(self.accounts, request, required=False)
        return answer(self.accounts, await self.accounts.log_in_with_passkey(body))
