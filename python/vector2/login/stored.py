"""The tables of the ready login. Users are found by name before any tenant is known, so
these models have no automatic tenant: each call filters by the tenant and user itself."""

from typing import Annotated

from vector2.core.unit import MaxLen
from vector2.data.model import Model, key, version


class LoginUser(Model, table="login_users", unique=[("username",)]):
    id: Annotated[str, MaxLen(32)] = key()
    tenant: Annotated[str, MaxLen(256)]
    username: Annotated[str, MaxLen(64)]
    password_hash: Annotated[str, MaxLen(256)]
    # Goes up with a new password or "log out everywhere". Older sessions then end.
    epoch: int = 0
    version: int = version()


class LoginSession(Model, table="login_sessions"):
    """One login on one device. Only the hash of its newest refresh token is kept."""

    id: Annotated[str, MaxLen(32)] = key()
    user_id: Annotated[str, MaxLen(32)]
    digest: Annotated[str, MaxLen(64)]
    epoch: int
    # Seconds since 1970.
    expires: int
    version: int = version()


class LoginKey(Model, table="login_keys", unique=[("digest",)]):
    id: Annotated[str, MaxLen(32)] = key()
    digest: Annotated[str, MaxLen(64)]
    tenant: Annotated[str, MaxLen(256)]
    user_id: Annotated[str, MaxLen(32)]
    name: Annotated[str, MaxLen(64)]
    # Names with a space between them: what the owner's token said, and what the key may do.
    claimed: Annotated[str, MaxLen(4096)]
    permissions: Annotated[str, MaxLen(4096)]
    # Seconds since 1970. 0: it does not expire.
    expires: int


class LoginMark(Model, table="login_marks"):
    """One row. Its number goes up with every change of the API keys."""

    id: Annotated[str, MaxLen(16)] = key()
    number: int


MODELS = (LoginUser, LoginSession, LoginKey, LoginMark)
