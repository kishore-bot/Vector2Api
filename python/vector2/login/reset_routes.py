"""Ready routes for "forgot password": `App(SignIn, PasswordReset)`. The user's name has to be
a mail address. It needs `[mail]`, and jobs, so PostgreSQL.

    [password_reset]
    url = "https://shop.example.com/reset"
"""

from dataclasses import dataclass

from vector2.config.secret import Secret
from vector2.config.settings import settings
from vector2.core.unit import command, unit
from vector2.jobs.api import job
from vector2.login.accounts import Accounts
from vector2.login.routes import GUESSES
from vector2.mail.message import Message
from vector2.mail.send import Mailer

_TEXT = """Somebody asked for a new password for your account.

Set it here within 30 minutes:
{link}

If that was not you, ignore this mail. Your password stays as it is.
"""


@settings("password_reset")
class ResetPage:
    """Where the page of the app is that asks for the new password."""

    url: str


@dataclass
class Forgot:
    username: str


@dataclass
class NewPassword:
    token: str
    password: Secret


@unit(path="/auth/password")
class PasswordReset:
    accounts: Accounts
    mail: Mailer
    page: ResetPage

    @command(path="/forgot", public=True, rate=GUESSES, mcp=False)
    async def forgot(self, body: Forgot) -> None:
        # The same work for every name. The job looks the account up.
        await self.send_link.later(body.username[:64])

    @job(retries=3)
    async def send_link(self, username: str) -> None:
        found = await self.accounts.request_reset(username)
        if found is not None:
            # After the #, so the token reaches no server log.
            link = f"{self.page.url}#token={found.token}"
            await self.mail.send(Message([found.mail], "Set a new password", _TEXT.format(link=link)))

    @command(path="/reset", public=True, rate=GUESSES, mcp=False)
    async def reset(self, body: NewPassword) -> None:
        await self.accounts.reset_password(body.token, body.password.reveal())
