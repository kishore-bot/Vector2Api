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
"""

import inspect
from collections.abc import Sequence
from dataclasses import dataclass

from vector2 import Secret, _engine, _loop

__all__ = ["Accounts", "User"]


@dataclass(frozen=True, slots=True)
class User:
    """An account. It never holds a password or a token."""

    id: str
    tenant: str
    username: str
    permissions: list[str]
    enabled: bool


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
        """Off: the account cannot log in, its sessions end and its API keys stop."""
        await _ask("login.set_enabled/1", (tenant, id, enabled))

    async def delete(self, id: str, *, tenant: str | None = None) -> None:
        """Removes the account with its sessions, keys and passkeys."""
        await _ask("login.delete/1", (tenant, id))
