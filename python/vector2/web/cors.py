"""CORS rules: which browser origins may call the API, and the headers that say so.

Only exact origins are accepted. `*` is allowed alone, never with credentials.
"""

import re
from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from urllib.parse import urlsplit

from vector2.core.errors import Forbidden, StartupError

_METHOD = re.compile(r"[A-Z]{1,16}")
_HEADER = re.compile(r"[A-Za-z0-9-]{1,128}")


def valid_origin(origin: str) -> str:
    """The origin in its one form: lower case, no path, no trailing slash.
    Raises StartupError for anything that is not an exact http or https origin."""
    try:
        url = urlsplit(origin)
        port = url.port
        ok = (
            url.scheme in ("http", "https")
            and bool(url.hostname)
            and url.username is None
            and url.password is None
            and url.path in ("", "/")
            and not (url.query or url.fragment)
            and all(ch.isascii() and not ch.isspace() and ch != "*" for ch in origin)
            and port != 0
        )
    except ValueError:
        ok = False
    if not ok:
        raise StartupError(
            f"vector.toml [cors].origins has {origin!r}. Use exact origins such as "
            "https://app.example.com, with no path and no wildcard"
        )
    return origin.lower().rstrip("/")


@dataclass(frozen=True, slots=True)
class CorsPolicy:
    """The checked settings. Build it with `policy()`."""

    origins: frozenset[str]
    methods: tuple[str, ...]
    headers: frozenset[str]
    expose: tuple[str, ...]
    credentials: bool
    max_age: int

    @property
    def any_origin(self) -> bool:
        return "*" in self.origins


def policy(*, origins: Iterable[str], methods: Iterable[str], headers: Iterable[str],
           expose: Iterable[str], credentials: bool, max_age: int) -> CorsPolicy:
    """Check the CORS settings and build a policy. Off when no origin is listed."""
    clean_origins = set()
    for origin in origins:
        clean_origins.add("*" if origin == "*" else valid_origin(origin))
    if "*" in clean_origins and len(clean_origins) > 1:
        raise StartupError("vector.toml [cors]: `*` cannot be listed with other origins. Use one or the other")
    if "*" in clean_origins and credentials:
        raise StartupError("vector.toml [cors]: `*` cannot be used with credentials = true. Name the origins")
    clean_methods = []
    for method in methods:
        if not _METHOD.fullmatch(method):
            raise StartupError(f"vector.toml [cors].methods has {method!r}. Use HTTP method names such as GET")
        clean_methods.append(method)
    clean_headers = set()
    for name in headers:
        if not _HEADER.fullmatch(name):
            raise StartupError(f"vector.toml [cors].headers has {name!r}. Use plain header names")
        clean_headers.add(name.lower())
    for name in expose:
        if not _HEADER.fullmatch(name):
            raise StartupError(f"vector.toml [cors].expose has {name!r}. Use plain header names")
    return CorsPolicy(frozenset(clean_origins), tuple(dict.fromkeys(clean_methods)), frozenset(clean_headers),
                      tuple(expose), credentials, max_age)


def allowed(cors: CorsPolicy, origin: str | None) -> bool:
    """True when a request from `origin` may get CORS headers. `null` never matches."""
    if not origin or not cors.origins:
        return False
    if cors.any_origin:
        return True
    return origin.lower() in cors.origins


def simple_headers(cors: CorsPolicy, origin: str | None) -> dict[str, str]:
    """Headers for an ordinary (non-preflight) response. Empty when not allowed."""
    if not allowed(cors, origin):
        return {}
    if cors.any_origin:
        headers = {"Access-Control-Allow-Origin": "*"}
    else:
        # The answer depends on Origin, so caches must keep one copy per origin.
        headers = {"Access-Control-Allow-Origin": origin, "Vary": "Origin"}
    if cors.credentials:
        headers["Access-Control-Allow-Credentials"] = "true"
    if cors.expose:
        headers["Access-Control-Expose-Headers"] = ", ".join(cors.expose)
    return headers


def preflight_headers(cors: CorsPolicy, origin: str | None, method: str | None,
                      requested: str | None) -> dict[str, str]:
    """Headers for an OPTIONS preflight. Raises Forbidden when the origin, the
    method or a requested header is not allowed."""
    if not allowed(cors, origin):
        raise Forbidden("This origin is not allowed by [cors].")
    if not method or method not in cors.methods:
        raise Forbidden("This method is not allowed by [cors].")
    asked = [name.strip().lower() for name in (requested or "").split(",") if name.strip()]
    if len(asked) > 32 or any(name not in cors.headers for name in asked):
        raise Forbidden("A requested header is not allowed by [cors].")
    headers = simple_headers(cors, origin)
    headers["Access-Control-Allow-Methods"] = ", ".join(cors.methods)
    if asked:
        headers["Access-Control-Allow-Headers"] = ", ".join(asked)
    headers["Access-Control-Max-Age"] = str(cors.max_age)
    vary = [headers.get("Vary")] if headers.get("Vary") else []
    vary += ["Access-Control-Request-Method", "Access-Control-Request-Headers"]
    headers["Vary"] = ", ".join(v for v in vary if v)
    return headers


def request_origin(headers: Mapping[str, str]) -> tuple[str | None, str | None, str | None]:
    """Origin, Access-Control-Request-Method and -Headers from a header mapping
    with lower-case names."""
    return (headers.get("origin"), headers.get("access-control-request-method"),
            headers.get("access-control-request-headers"))
