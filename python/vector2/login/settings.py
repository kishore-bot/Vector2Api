"""What an app decides about its login.

    @provider
    def login() -> Login:
        return Login(sign_up=True, tenant="acme", cookie=True, origins=("https://shop.example.com",))
"""

import re
from dataclasses import dataclass

from vector2.config.secret import Secret
from vector2.config.settings import settings
from vector2.core.errors import StartupError

_ORIGIN = re.compile(r"https://[a-z0-9.-]+(:[0-9]{1,5})?|https://\[[0-9a-f:.]+\](:[0-9]{1,5})?")
_UNITS = {"s": 1, "m": 60, "h": 3600, "d": 86400}


def seconds(text: str, what: str, least: int, most: int) -> int:
    """`"15m"`, `"12h"` or `"30d"` as seconds, within the limits."""
    found = re.fullmatch(r"([0-9]{1,9})([smhd])", text) if isinstance(text, str) else None
    value = int(found[1]) * _UNITS[found[2]] if found else 0
    if not least <= value <= most:
        raise StartupError(f'{what} is a time such as "15m" or "30d", from {least} to {most} seconds')
    return value


@dataclass(frozen=True, slots=True, kw_only=True)
class Login:
    """`sign_up` lets anybody make an account, in the tenant `tenant` or in the one that a
    `Membership` chooses. `cookie` keeps the tokens in cookies, for browsers, and needs the
    `origins` of the websites. `access` and `refresh` are how long the tokens work."""

    sign_up: bool = False
    tenant: str | None = None
    cookie: bool = False
    origins: tuple[str, ...] = ()
    access: str = "15m"
    refresh: str = "30d"
    api_keys: bool = False

    def __post_init__(self) -> None:
        seconds(self.access, "Login(access=...)", 30, 86400)
        seconds(self.refresh, "Login(refresh=...)", 60, 366 * 86400)
        if self.cookie and not self.origins:
            raise StartupError('Login(cookie=True) needs origins, such as origins=("https://shop.example.com",)')
        for origin in self.origins:
            if not _ORIGIN.fullmatch(origin):
                raise StartupError(f"Login(origins=...): {origin!r} is not like https://shop.example.com")


@settings("login")
class LoginKeys:
    """The private keys, from the vault: `vector secrets set login.key`. Make one with
    `python -m vector2.login.new_key`. `previous` still verifies while a new key takes over."""

    key: Secret | None = None
    previous: Secret | None = None
