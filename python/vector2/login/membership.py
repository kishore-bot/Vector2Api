"""Where the app decides about its users.

    @provider
    class OwnTeam(Membership):
        access: Access

        async def tenant(self, new: SignUp) -> str:
            return f"team-{new.username}"

        async def joined(self, user: User) -> None:
            await self.access.first_admin(user.tenant, user.id, Admin)
"""

from dataclasses import dataclass

from vector2.core.errors import Forbidden


@dataclass(frozen=True, slots=True)
class SignUp:
    """What a new user asked for. `invite` is whatever the app gave them: check it."""

    username: str
    invite: str = ""


@dataclass(frozen=True, slots=True)
class User:
    id: str
    tenant: str
    username: str


class Membership:
    async def tenant(self, new: SignUp) -> str:
        """The tenant of a new account. Raise `Forbidden` to refuse it."""
        raise Forbidden("nobody can sign up here")

    async def joined(self, user: User) -> None:
        """After a new account was stored. When it raises, the account is removed again."""

    async def permissions(self, user: User) -> list[str]:
        """Permission or role names that go into the tokens of this user."""
        return []
