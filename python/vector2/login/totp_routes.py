"""Ready routes for two-step login: `App(SignIn, TwoStepSignIn)`, with `Login(totp=True)`."""

from dataclasses import dataclass

from vector2.config.secret import Secret
from vector2.core.unit import Caller, command, unit
from vector2.login.accounts import Accounts
from vector2.login.two_step import NewSecret


@dataclass
class Password:
    password: Secret


@dataclass
class Code:
    code: str


@dataclass
class PasswordAndCode:
    password: Secret
    code: str


@unit(path="/auth/totp")
class TwoStepSignIn:
    accounts: Accounts

    @command(path="/", mcp=False)
    async def start(self, caller: Caller, body: Password) -> NewSecret:
        return await self.accounts.start_two_step(caller, body.password.reveal())

    @command(path="/confirm", mcp=False)
    async def confirm(self, caller: Caller, body: Code) -> list[str]:
        return await self.accounts.confirm_two_step(caller, body.code)

    @command(path="/off", mcp=False)
    async def stop(self, caller: Caller, body: PasswordAndCode) -> None:
        await self.accounts.stop_two_step(caller, body.password.reveal(), body.code)
