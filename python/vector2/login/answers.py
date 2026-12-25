"""What the ready routes answer: the tokens in the body, or in cookies."""

from dataclasses import dataclass

from vector2.core.reply import Reply, Request
from vector2.login import cookies
from vector2.login.accounts import Accounts, Tokens

_NO_STORE = ("cache-control", "no-store")


@dataclass(frozen=True, slots=True)
class TokenAnswer:
    expires_in: int
    # None when they are in cookies, where a script of the page cannot read them.
    access_token: str | None = None
    refresh_token: str | None = None


def answer(accounts: Accounts, tokens: Tokens) -> Reply:
    if not accounts.login.cookie:
        found = TokenAnswer(tokens.expires_in, tokens.access_token, tokens.refresh_token)
        return Reply.json(found, headers=[_NO_STORE])
    headers = cookies.set_cookies(tokens.access_token, tokens.expires_in, tokens.refresh_token,
                                  accounts.refresh_seconds)
    return Reply.json(TokenAnswer(tokens.expires_in), headers=[_NO_STORE, *headers])


def check_origin(accounts: Accounts, request: Request, *, required: bool) -> None:
    if accounts.login.cookie:
        cookies.check_origin(request, accounts.login.origins, required=required)
