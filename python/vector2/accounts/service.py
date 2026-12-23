"""Built-in local accounts: register, log in, log out, change and reset passwords.

Optional. It works beside OIDC: a route can accept either a session from here
or a bearer token from `[auth]`. Sessions are the signed cookies of
vector2.web.sessions, so the server keeps no session table.

    accounts = Accounts(Sessions.from_settings(session_settings))
    token = accounts.login("member-1@example.test", password)   # set it as the session cookie
    accounts.session_user(token)                           # "member-1@example.test" or None

A password reset or change adds one to the account's epoch. Every session
sealed earlier then stops working.
"""

import re
import time
import unicodedata
from collections.abc import Callable
from dataclasses import dataclass
from typing import Protocol

from vector2.accounts import passwords
from vector2.accounts.guard import Lockout, ResetTokens
from vector2.core.errors import Conflict, Forbidden, Invalid
from vector2.web.sessions import Sessions

USERNAME = re.compile(r"[a-z0-9][a-z0-9._@+-]{0,63}")
FAILED = "The username or password is wrong, or the account is locked. Try again later."


@dataclass(slots=True)
class Account:
    username: str
    password_hash: str
    epoch: int = 0
    created: float = 0.0


class AccountStore(Protocol):
    def get(self, username: str) -> Account | None: ...
    def put(self, account: Account) -> None: ...


class MemoryAccounts:
    """Accounts in memory. Use it for tests and single runs; a database store
    takes its place in a real deployment."""

    def __init__(self) -> None:
        self._accounts: dict[str, Account] = {}

    def get(self, username: str) -> Account | None:
        return self._accounts.get(username)

    def put(self, account: Account) -> None:
        self._accounts[account.username] = account


def normalize(username: object) -> str:
    """The stored form of a username: NFKC, lower case, no spaces around it."""
    if not isinstance(username, str):
        raise Invalid("username must be text")
    name = unicodedata.normalize("NFKC", username).strip().casefold()
    if not USERNAME.fullmatch(name):
        raise Invalid("username: 1 to 64 letters, digits, dots, dashes, underscores, @ or +, starting with a letter or digit")
    return name


class Accounts:
    def __init__(self, sessions: Sessions, store: AccountStore | None = None, *,
                 lockout: Lockout | None = None, resets: ResetTokens | None = None,
                 clock: Callable[[], float] = time.time) -> None:
        self._sessions = sessions
        self._store: AccountStore = store or MemoryAccounts()
        self._lockout = lockout or Lockout()
        self._resets = resets or ResetTokens()
        self._clock = clock

    def register(self, username: str, password: str) -> None:
        """Creates an account. Raises `Conflict` when the name is taken."""
        name = normalize(username)
        passwords.check_policy(password)
        if self._store.get(name) is not None:
            raise Conflict("that username is taken")
        self._store.put(Account(name, passwords.hash_password(password), created=self._clock()))

    def login(self, username: object, password: object) -> str:
        """The session token for a correct login. Every failure raises the same
        `Forbidden`, whether the name is unknown, the password is wrong, or the
        account is locked. The password check runs in every case, so the time
        taken does not show which one it was."""
        try:
            name = normalize(username)
        except Invalid:
            name = ""
        account = self._store.get(name) if name else None
        stored = account.password_hash if account is not None else passwords.dummy_hash()
        # Every path runs the hash, even when the input is not text, so the time does not tell them apart.
        matches = passwords.verify_password(password if isinstance(password, str) else "", stored)
        locked = bool(name) and self._lockout.locked(name)
        if account is None or locked or not matches:
            if account is not None and not locked:
                self._lockout.failed(name)
            raise Forbidden(FAILED)
        self._lockout.succeeded(name)
        return self._sessions.seal({"uid": name, "epoch": account.epoch})

    def session_user(self, token: str | None) -> str | None:
        """The username of a valid session, or None. A session from before the last
        password change is not valid."""
        data = self._sessions.open(token)
        uid = data.get("uid") if data is not None else None
        if not isinstance(uid, str):
            return None
        account = self._store.get(uid)
        if account is None or data.get("epoch") != account.epoch:
            return None
        return account.username

    def change_password(self, username: str, old: str, new: str) -> None:
        """Changes the password after the old one was checked. Signs out the other sessions."""
        name = normalize(username)
        account = self._store.get(name)
        stored = account.password_hash if account is not None else passwords.dummy_hash()
        matches = passwords.verify_password(old, stored)
        # A wrong old password counts toward the lockout, as a failed login does.
        locked = self._lockout.locked(name)
        if account is None or locked or not matches:
            if account is not None and not locked:
                self._lockout.failed(name)
            raise Forbidden(FAILED)
        self._set_password(account, new)

    def request_reset(self, username: object) -> str | None:
        """A reset token for an existing account, or None. The caller should answer
        the same way in both cases, so the answer does not show who has an account.
        Send the token only by mail, never in the response."""
        try:
            name = normalize(username)
        except Invalid:
            return None
        if self._store.get(name) is None:
            return None
        return self._resets.issue(name)

    def reset_password(self, token: object, new: str) -> None:
        """Sets a new password with a reset token. The token is used up at once.
        The policy is checked first, so a weak password does not use up the token."""
        passwords.check_policy(new)
        name = self._resets.redeem(token)
        account = self._store.get(name) if name else None
        if account is None:
            raise Forbidden("this reset link is wrong, expired or used. Ask for a new one")
        self._set_password(account, new)
        self._lockout.succeeded(account.username)

    def _set_password(self, account: Account, new: str) -> None:
        self._store.put(Account(account.username, passwords.hash_password(new),
                                epoch=account.epoch + 1, created=account.created))
        # A link sent before the change must not set the password again.
        self._resets.forget(account.username)

    def logout(self) -> str:
        """The header value that clears the session cookie."""
        return self._sessions.clear_cookie()
