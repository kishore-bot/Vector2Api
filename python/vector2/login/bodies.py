"""Request bodies that more than one of the ready units reads."""

from dataclasses import dataclass, field

from vector2.config.secret import Secret


@dataclass
class Password:
    password: Secret


@dataclass
class KeyRequest:
    """A new API key. The password is asked, so a stolen access token cannot make one."""

    name: str
    password: Secret
    permissions: list[str] = field(default_factory=list)
    # Such as "90d". Empty: it works until it is removed.
    expires_in: str = ""
