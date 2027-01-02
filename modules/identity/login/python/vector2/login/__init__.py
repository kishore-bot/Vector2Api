"""Login and accounts. Declarations only: the work is done in Rust, by the module `login`.

The ready routes under `/auth` come with `[login]` in vector.toml. `Accounts` is for
your own code, such as a route that invites people:

    @unit
    class Team:
        accounts: Accounts

        @command(path="/members", allow="team:manage")
        async def add(self, body: NewMember) -> User:
            return await self.accounts.create(body.username, body.password)

Inside a request every call acts in the tenant of the caller. Outside a request,
such as in `@on_start`, name the `tenant`. A call that changes an account is refused
for a caller with an API key.

What the ready routes answer about ways into an account:

- `POST /auth/password/reset` ends every session and every API key, and answers
  `{"api_keys_ended": int, "passkeys": [{"id", "name", "added", "last_used"}]}`
  (times in seconds since 1970, `last_used` 0 for never). The passkeys stay; a
  mail lists them too.
- With two-step login on, `POST /auth/keys`, `POST /auth/password` and
  `POST /auth/passkeys/options` need `code` beside the password, as
  `POST /auth/login` does.
- `POST /auth/totp` says what logs in without a code: `{"secret", "uri",
  "api_keys": int, "passkeys": int}`.
- `POST /auth/password` keeps the API keys and says how many there are, in
  `api_keys`. `DELETE /auth/keys/all` removes all of the caller: `{"removed": int}`.
- A reset, a password change, "log out everywhere", switching off and deleting
  also end the access tokens: within at most 10 seconds and two reads of the
  database. While the database cannot be read they end by their own time.
- One address has at most 20 open passkey logins; its oldest goes first.
"""

import inspect
from collections.abc import Sequence
from dataclasses import dataclass

from vector2 import Secret, _engine, _loop

__all__ = ["Accounts", "Passkey", "User"]


@dataclass(frozen=True, slots=True)
class User:
    """An account. It never holds a password or a token."""

    id: str
    tenant: str
    username: str
    permissions: list[str]
    enabled: bool


@dataclass(frozen=True, slots=True)
class Passkey:
    """A passkey of an account. Times are seconds since 1970."""

    id: str
    name: str
    added: int
    #: 0: never used to log in.
    last_used: int


async def _ask(service: str, args: tuple[object, ...], returns: type | None = None) -> object:
    reply = _engine.module_ask(service, (_loop.asker.get(), *args), returns, "")
    if inspect.isawaitable(reply):
        reply = await reply
    return reply


class Accounts:
    """The accounts of the login. Ask for it by type; it holds no state."""

    def __init__(self, entry: str = ""):
        self._entry = entry

    async def create(
        self,
        username: str,
        password: Secret,
        *,
        permissions: Sequence[str] = (),
        tenant: str | None = None,
    ) -> User:
        """A new account that may log in at once. `Conflict` when the name is taken."""
        args = (tenant, username, password.reveal(), list(permissions))
        return await _ask("login.create/1", args, User)

    async def get(self, id: str, *, tenant: str | None = None) -> User:
        return await _ask("login.user/1", (tenant, id), User)

    async def set_permissions(self, id: str, permissions: Sequence[str], *, tenant: str | None = None) -> None:
        """Counts for tokens made from now on, and for API keys within 5 seconds."""
        await _ask("login.set_permissions/1", (tenant, id, list(permissions)))

    async def set_enabled(self, id: str, enabled: bool, *, tenant: str | None = None) -> None:
        """Off: the account cannot log in, its sessions and access tokens end and its API keys stop.

        Every worker knows within at most 10 seconds and two reads of the database.
        """
        await _ask("login.set_enabled/1", (tenant, id, enabled))

    async def delete(self, id: str, *, tenant: str | None = None) -> None:
        """Removes the account with its sessions, keys and passkeys. Its access
        tokens end as after `set_enabled(id, False)`."""
        await _ask("login.delete/1", (tenant, id))

    async def remove_keys(self, id: str, *, tenant: str | None = None) -> int:
        """Removes every API key of the account. Gives how many there were."""
        return await _ask("login.remove_keys/1", (tenant, id), int)

    async def stop_two_step(self, id: str, *, tenant: str | None = None) -> None:
        """Switches two-step login off for a person who is locked out: the secret and
        the recovery codes go, and every session ends. API keys and passkeys stay.

        When somebody else knows the password, let the person reset it first.
        """
        await _ask("login.stop_two_step/1", (tenant, id))

    async def remove_passkeys(self, id: str, *, tenant: str | None = None) -> int:
        """Removes every passkey of the account, such as one that a thief added, and
        ends every session. Gives how many there were. API keys stay."""
        return await _ask("login.remove_passkeys/1", (tenant, id), int)

    async def passkeys(self, id: str, *, tenant: str | None = None) -> list[Passkey]:
        """The passkeys of the account, such as to show them to support staff."""
        return await _ask("login.passkeys/1", (tenant, id), list[Passkey])
