"""The tokens as cookies of a browser. The engine reads the access cookie itself."""

from vector2.core.errors import Forbidden
from vector2.core.reply import Request
from vector2.login.accounts import ACCESS_COOKIE

REFRESH_COOKIE = "__Host-refresh"


def _cookie(name: str, value: str, seconds: int, same_site: str) -> tuple[str, str]:
    return "set-cookie", f"{name}={value}; Path=/; Max-Age={seconds}; HttpOnly; Secure; SameSite={same_site}"


def set_cookies(access: str, access_seconds: int, refresh: str, refresh_seconds: int) -> list[tuple[str, str]]:
    return [_cookie(ACCESS_COOKIE, access, access_seconds, "Lax"),
            _cookie(REFRESH_COOKIE, refresh, refresh_seconds, "Strict")]


def clear_cookies() -> list[tuple[str, str]]:
    return [_cookie(ACCESS_COOKIE, "", 0, "Lax"), _cookie(REFRESH_COOKIE, "", 0, "Strict")]


def _values(request: Request, name: bytes) -> list[bytes]:
    return [value for key, value in request.headers if key == name]


def check_origin(request: Request, allowed: tuple[str, ...], *, required: bool) -> None:
    """Another website can make a browser send a request here, but not with our `Origin`."""
    origins = [value.decode("latin-1") for value in _values(request, b"origin")]
    if not origins and not required:
        return
    if len(origins) != 1 or origins[0] not in allowed:
        raise Forbidden("this website may not do that")


def refresh_cookie(request: Request) -> str:
    """The refresh token of the cookie, or an empty text. Two of them count as none."""
    found = []
    for line in _values(request, b"cookie"):
        for part in line.decode("latin-1").split(";"):
            name, _, value = part.strip().partition("=")
            if name == REFRESH_COOKIE:
                found.append(value)
    return found[0] if len(found) == 1 else ""
