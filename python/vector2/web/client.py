"""An outgoing HTTP client with timeouts, retries, a response size limit, and no
requests to private networks unless the settings say so.

Each attempt connects to the address that was checked, so a second DNS lookup
cannot point the request somewhere else. Every redirect is checked the same way.
A redirect to another origin drops the credential headers, and a redirect from
https to http is refused. Only idempotent methods are retried.
"""

import asyncio
import http.client
import ipaddress
import random
import socket
import ssl
import time
from collections.abc import Awaitable, Callable, Mapping
from dataclasses import dataclass
from urllib.parse import urljoin, urlsplit

from vector2.core.errors import VectorError
from vector2.runtime.trace_context import inject as inject_traceparent

ALLOWED_SCHEMES = ("http", "https")
IDEMPOTENT = frozenset({"GET", "HEAD", "QUERY", "PUT", "DELETE", "OPTIONS"})
RETRY_STATUS = frozenset({429, 502, 503, 504})
REDIRECT_STATUS = frozenset({301, 302, 303, 307, 308})
# Sent only to the origin they were given for, never after a redirect to another one.
CREDENTIALS = frozenset({"authorization", "cookie", "proxy-authorization"})
_CHUNK = 64 * 1024


class OutboundError(VectorError):
    """The outside call failed, or its answer broke a rule."""

    status = 502
    code = "E_OUTBOUND"


@dataclass(frozen=True, slots=True)
class Target:
    scheme: str
    host: str
    port: int
    path: str
    ip: str


@dataclass(frozen=True, slots=True)
class Response:
    status: int
    headers: Mapping[str, str]
    body: bytes


Resolver = Callable[..., list]
Transport = Callable[[Target, str, Mapping[str, str], bytes | None, float, int], Response]


# NAT64 (RFC 6052): a gateway turns these into the IPv4 address in the last 32 bits.
_NAT64 = ipaddress.ip_network("64:ff9b::/96")
# Deprecated ranges that `is_global` still counts as public: IPv4-compatible and site-local.
_OLD = (ipaddress.ip_network("::/96"), ipaddress.ip_network("fec0::/10"))


def _address(text: str) -> ipaddress.IPv4Address | ipaddress.IPv6Address:
    address = ipaddress.ip_address(text.split("%", 1)[0])
    if isinstance(address, ipaddress.IPv6Address) and address.ipv4_mapped is not None:
        return address.ipv4_mapped
    if isinstance(address, ipaddress.IPv6Address) and address in _NAT64:
        return ipaddress.IPv4Address(int(address) & 0xFFFFFFFF)
    return address


def resolve_target(url: str, *, allow_private: bool = False, resolve: Resolver = socket.getaddrinfo) -> Target:
    """Check a URL and pick the address to connect to. Raises OutboundError for
    a bad scheme, embedded credentials, or any address that is not public."""
    try:
        parts = urlsplit(url)
        port = parts.port
    except ValueError as error:
        raise OutboundError(f"The URL {url!r} is not valid") from error
    if parts.scheme not in ALLOWED_SCHEMES or not parts.hostname:
        raise OutboundError("Only http and https URLs with a host can be called")
    if parts.username is not None or parts.password is not None:
        raise OutboundError("URLs with a user name or password are refused")
    host = parts.hostname
    port = port or (443 if parts.scheme == "https" else 80)
    try:
        infos = resolve(host, port, type=socket.SOCK_STREAM)
    except (OSError, UnicodeError) as error:  # UnicodeError: a name that IDNA cannot encode
        raise OutboundError(f"Cannot find {host}") from error
    addresses = []
    for info in infos:
        text = info[4][0]
        address = _address(text)
        if not allow_private and (not address.is_global or any(address in old for old in _OLD)):
            raise OutboundError(f"{host} is a private address, and calls to it are refused")
        addresses.append(text.split("%", 1)[0])
    if not addresses:
        raise OutboundError(f"Cannot find {host}")
    path = (parts.path or "/") + (f"?{parts.query}" if parts.query else "")
    return Target(parts.scheme, host, port, path, addresses[0])


def send_once(target: Target, method: str, headers: Mapping[str, str], body: bytes | None,
              timeout: float, max_bytes: int) -> Response:
    """One HTTP/1.1 request to the checked address. Blocking; run it in a thread."""
    default = (target.scheme == "https" and target.port == 443) or (target.scheme == "http" and target.port == 80)
    host_header = target.host if default else f"{target.host}:{target.port}"
    lines = [f"{method} {target.path} HTTP/1.1", f"Host: {host_header}", "Connection: close",
             "User-Agent: vector2"]
    for name, value in headers.items():
        if any(ch in name + value for ch in "\r\n\x00") or name.lower() in ("host", "connection", "content-length"):
            raise OutboundError(f"The header {name!r} is not allowed")
        lines.append(f"{name}: {value}")
    if body is not None:
        lines.append(f"Content-Length: {len(body)}")
    try:
        head = ("\r\n".join(lines) + "\r\n\r\n").encode("latin-1")
    except UnicodeEncodeError as error:
        raise OutboundError("The URL or a header has characters that HTTP cannot carry") from error
    # One deadline for the whole call. Each socket step gets only what is left,
    # so a slow server cannot keep the call open by trickling bytes.
    deadline = time.monotonic() + timeout

    def budget() -> None:
        left = deadline - time.monotonic()
        if left <= 0:
            raise TimeoutError("the call took longer than its time limit")
        sock.settimeout(left)

    sock = socket.create_connection((target.ip, target.port), timeout=timeout)
    try:
        if target.scheme == "https":
            budget()
            sock = ssl.create_default_context().wrap_socket(sock, server_hostname=target.host)
        budget()
        sock.sendall(head + (body or b""))
        reply = http.client.HTTPResponse(sock, method=method)
        budget()
        reply.begin()
        collected = bytearray()
        while True:
            budget()
            piece = reply.read1(_CHUNK)  # returns what has arrived, so the deadline is checked often
            if not piece:
                break
            collected += piece
            if len(collected) > max_bytes:
                raise OutboundError(f"The answer is larger than {max_bytes} bytes")
        found = {name.lower(): value for name, value in reply.getheaders()}
        return Response(reply.status, found, bytes(collected))
    finally:
        sock.close()


def _default_port(scheme: str) -> int:
    return 443 if scheme == "https" else 80


class Client:
    """Calls outside services. Build one per app and reuse it.

    `retries` counts the extra tries after a failure. Waits grow from `backoff`
    seconds, double each time, and get random jitter. A `Retry-After` longer than
    `backoff_cap` is not waited for. `transport`, `sleep` and `resolve` can be
    replaced in tests.
    """

    @classmethod
    def from_settings(cls, settings, *, breaker=None, **changes) -> "Client":
        """Build from an `HttpClientSettings` (see vector2.web.settings)."""
        return cls(timeout=settings.timeout, retries=settings.retries,
                   max_response=settings.max_response_bytes, max_redirects=settings.max_redirects,
                   allow_private=settings.allow_private, breaker=breaker, **changes)

    def __init__(self, *, timeout: float = 10.0, retries: int = 2, max_response: int = 10 * 1024 * 1024,
                 max_redirects: int = 5, allow_private: bool = False, backoff: float = 0.2,
                 backoff_cap: float = 5.0, resolve: Resolver = socket.getaddrinfo,
                 transport: Transport = send_once,
                 sleep: Callable[[float], Awaitable[None]] = asyncio.sleep,
                 rng: Callable[[], float] = random.random, breaker=None):
        if not 0 < timeout <= 300 or not 0 <= retries <= 10 or max_redirects < 0:
            raise ValueError("timeout must be 0 to 300 seconds, retries 0 to 10, redirects 0 or more")
        self._timeout = timeout
        self._retries = retries
        self._max_response = max_response
        self._max_redirects = max_redirects
        self._allow_private = allow_private
        self._backoff = backoff
        self._cap = backoff_cap
        self._resolve = resolve
        self._transport = transport
        self._sleep = sleep
        self._rng = rng
        self._breaker = breaker

    async def request(self, method: str, url: str, *, headers: Mapping[str, str] | None = None,
                      body: bytes | None = None) -> Response:
        method = method.upper()
        if method not in IDEMPOTENT | {"POST", "PATCH"}:
            raise OutboundError(f"The method {method} is not allowed")
        extra = dict(headers or {})
        inject_traceparent(extra)  # W3C trace context; a no-op without an active trace
        for hop in range(self._max_redirects + 1):
            # The lookup blocks, so it runs in a thread and keeps the event loop free.
            try:
                async with asyncio.timeout(self._timeout):
                    target = await asyncio.to_thread(resolve_target, url, allow_private=self._allow_private,
                                                     resolve=self._resolve)
            except TimeoutError as error:
                raise OutboundError(f"The name lookup for {url!r} took too long") from error
            reply = await self._with_retries(method, target, extra, body)
            if reply.status not in REDIRECT_STATUS or "location" not in reply.headers:
                return reply
            if hop == self._max_redirects:
                raise OutboundError(f"More than {self._max_redirects} redirects")
            try:
                url = urljoin(url, reply.headers["location"])
                after = urlsplit(url)
                origin = (after.scheme, after.hostname, after.port or _default_port(after.scheme))
            except ValueError as error:
                raise OutboundError("The redirect location is not a valid URL") from error
            if target.scheme == "https" and after.scheme != "https":
                raise OutboundError("A redirect from https to plain http is refused")
            if origin != (target.scheme, target.host, target.port):
                extra = {name: value for name, value in extra.items() if name.lower() not in CREDENTIALS}
            # 303 means GET the new place. After 301 or 302 a QUERY stays a QUERY (RFC 10008).
            to_get = reply.status == 303 or (reply.status in (301, 302) and method != "QUERY")
            if to_get and method not in ("GET", "HEAD"):
                method, body = "GET", None
        raise OutboundError("Too many redirects")  # not reached

    async def _with_retries(self, method: str, target: Target, headers: Mapping[str, str],
                            body: bytes | None) -> Response:
        tries = 1 + (self._retries if method in IDEMPOTENT else 0)
        for attempt in range(tries):
            last = attempt == tries - 1
            try:
                reply = await self._attempt(method, target, headers, body)
            except (OSError, http.client.HTTPException, TimeoutError) as error:
                if last:
                    raise OutboundError(f"The call to {target.host} failed") from error
                await self._sleep(self._delay(attempt))
                continue
            if reply.status in RETRY_STATUS and not last:
                wait = self._retry_after(reply.headers.get("retry-after"))
                if wait is None:
                    return reply
                await self._sleep(max(wait, self._delay(attempt)))
                continue
            return reply
        raise OutboundError("No attempt was made")  # not reached

    async def _attempt(self, method, target, headers, body) -> Response:
        async def run() -> Response:
            return await asyncio.to_thread(self._transport, target, method, headers, body,
                                           self._timeout, self._max_response)
        if self._breaker is None:
            return await run()
        async with self._breaker.call():
            return await run()

    def _delay(self, attempt: int) -> float:
        base = min(self._cap, self._backoff * (2 ** attempt))
        return base * (0.5 + self._rng() / 2)

    def _retry_after(self, value: str | None) -> float | None:
        """Seconds to wait, or None when the server asks for longer than we allow."""
        if value is None:
            return 0.0
        try:
            seconds = float(value)
        except ValueError:
            return 0.0
        if seconds < 0 or seconds > self._cap:
            return None
        return seconds
