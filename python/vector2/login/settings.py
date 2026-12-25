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
    `origins` of the websites. `access` and `refresh` are how long the tokens work.
    `totp` allows two-step login. `passkeys` is the host name that passkeys belong to,
    such as "shop.example.com", and needs `origins` too."""

    sign_up: bool = False
    tenant: str | None = None
    cookie: bool = False
    origins: tuple[str, ...] = ()
    access: str = "15m"
    refresh: str = "30d"
    api_keys: bool = False
    totp: bool = False
    passkeys: str = ""

    def __post_init__(self) -> None:
        seconds(self.access, "Login(access=...)", 30, 86400)
        seconds(self.refresh, "Login(refresh=...)", 60, 366 * 86400)
        if self.cookie and not self.origins:
            raise StartupError('Login(cookie=True) needs origins, such as origins=("https://shop.example.com",)')
        for origin in self.origins:
            if not _ORIGIN.fullmatch(origin):
                raise StartupError(f"Login(origins=...): {origin!r} is not like https://shop.example.com")
        if self.passkeys:
            hosts = [origin.removeprefix("https://").rsplit(":", 1)[0] for origin in self.origins]
            if not hosts or not all(host == self.passkeys or host.endswith("." + self.passkeys) for host in hosts):
                raise StartupError(f"Login(passkeys={self.passkeys!r}) needs origins of that host, such as "
                                   f'origins=("https://{self.passkeys}",)')


@settings("login")
class LoginKeys:
    """The keys, from the vault. `key` signs the tokens: `vector secrets set login.key` with
    what `python -m vector2.login.new_key` prints. `previous` still verifies while a new key
    takes over. `data` encrypts the two-step secrets (`python -m vector2.login.new_key data`),
    and `previous_data` still opens what an older one encrypted."""

    key: Secret | None = None
    previous: Secret | None = None
    data: Secret | None = None
    previous_data: Secret | None = None
