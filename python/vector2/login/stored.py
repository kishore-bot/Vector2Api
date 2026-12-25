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
    # What the key may do at most: names with a space between them.
    permissions: Annotated[str, MaxLen(4096)]
    # Seconds since 1970. 0: it does not expire.
    expires: int


class LoginMark(Model, table="login_marks"):
    """One row. Its number goes up with every change of the API keys."""

    id: Annotated[str, MaxLen(16)] = key()
    number: int


class LoginTotp(Model, table="login_totp"):
    """The id is the user's. `sealed` is the secret, encrypted."""

    id: Annotated[str, MaxLen(32)] = key()
    sealed: Annotated[str, MaxLen(256)]
    enabled: bool
    # The newest time step that was used: no code works twice.
    last_step: int
    version: int = version()


class LoginRecovery(Model, table="login_recovery"):
    """One unused recovery code. The id is its hash."""

    id: Annotated[str, MaxLen(64)] = key()
    user_id: Annotated[str, MaxLen(32)]


class LoginPasskey(Model, table="login_passkeys"):
    """The id is the hash of the credential id."""

    id: Annotated[str, MaxLen(64)] = key()
    user_id: Annotated[str, MaxLen(32)]
    name: Annotated[str, MaxLen(64)]
    algorithm: int
    public_key: Annotated[str, MaxLen(256)]
    counter: int
    version: int = version()


class LoginChallenge(Model, table="login_challenges"):
    """A challenge that waits for its answer. The id is its hash. `user_id` is empty for a login."""

    id: Annotated[str, MaxLen(64)] = key()
    user_id: Annotated[str, MaxLen(32)]
    expires: int


class LoginReset(Model, table="login_resets"):
    """A "forgot password" link that was sent. The id is the hash of its token."""

    id: Annotated[str, MaxLen(64)] = key()
    user_id: Annotated[str, MaxLen(32)]
    epoch: int
    expires: int


MODELS = (LoginUser, LoginSession, LoginKey, LoginMark, LoginTotp, LoginRecovery, LoginPasskey, LoginChallenge,
          LoginReset)
