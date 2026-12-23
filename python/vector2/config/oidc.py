"""Fetch and refresh the signing keys of a configured OIDC provider."""

import asyncio
import contextlib
import json
import re
import socket
import ssl
lazy from email.parser import BytesHeaderParser  # loads only when OIDC discovery runs
from urllib.parse import urlsplit

from vector2 import _native
from vector2.core.errors import StartupError

_BODY_LIMIT = 256 * 1024
_HEADER_LIMIT = 16 * 1024
_TIMEOUT = 5
_POLL = 0.1
_FETCH_ERRORS = (ValueError, OSError, EOFError, asyncio.LimitOverrunError)
_STARTUP_ERRORS = _FETCH_ERRORS + (RecursionError,)


def _endpoint(url, name):
    message = f"auth.{name} needs an absolute HTTPS URL without credentials or fragments"
    if (not isinstance(url, str) or not url.isascii()
            or any(ord(char) <= 32 or ord(char) == 127 for char in url)
            or "#" in url or "\\" in url):
        raise ValueError(message)
    try:
        parts = urlsplit(url)
        port = parts.port
    except ValueError:
        raise ValueError(message) from None
    if (parts.scheme != "https" or port == 0 or not re.fullmatch(
            r"(?:[a-zA-Z0-9._-]+|\[[a-fA-F0-9:.]+\])(?::[0-9]+)?", parts.netloc)):
        raise ValueError(message)
    return parts


def validate(settings):
    """Check the issuer and any explicit signing-key endpoint."""
    _endpoint(settings.issuer, "issuer")
    if "?" in settings.issuer:
        raise ValueError("auth.issuer cannot contain a query")
    if settings.jwks_uri is not None:
        _endpoint(settings.jwks_uri, "jwks_uri")


class _Fetcher:
    def __init__(self, tls):
        self.tls = tls
        self.resolution = None

    async def _connect(self, endpoint):
        loop = asyncio.get_running_loop()
        if self.resolution is None:
            self.resolution = asyncio.create_task(loop.getaddrinfo(
                endpoint.hostname, endpoint.port or 443, type=socket.SOCK_STREAM,
            ))
        # Keep at most one DNS lookup even when getaddrinfo outlasts the deadline.
        try:
            addresses = await asyncio.shield(self.resolution)
        finally:
            if self.resolution.done():
                self.resolution = None
        for family, _, _, _, address in addresses:
            try:
                return await asyncio.open_connection(
                    address[0], address[1], family=family, flags=socket.AI_NUMERICHOST,
                    ssl=self.tls, server_hostname=endpoint.hostname, limit=_HEADER_LIMIT,
                )
            except OSError:
                continue
        raise OSError("cannot connect to OIDC provider")

    async def get(self, endpoint):
        path = endpoint.path or "/"
        if endpoint.query:
            path += "?" + endpoint.query
        async with asyncio.timeout(_TIMEOUT):
            reader, writer = await self._connect(endpoint)
            try:
                writer.write(
                    f"GET {path} HTTP/1.1\r\nHost: {endpoint.netloc}\r\n"
                    "Accept: application/json\r\nConnection: close\r\n\r\n".encode("ascii")
                )
                await writer.drain()
                return await _response(reader)
            finally:
                writer.transport.abort()


async def _response(reader):
    status, _, raw_headers = (await reader.readuntil(b"\r\n\r\n")).partition(b"\r\n")
    if not re.fullmatch(rb"HTTP/1\.[01] 200(?: [^\r\n]*)?", status):
        raise ValueError("OIDC provider returned a non-success response")
    headers = BytesHeaderParser().parsebytes(raw_headers)
    if headers.defects:
        raise ValueError("invalid OIDC response headers")
    lengths = headers.get_all("Content-Length", [])
    encodings = headers.get_all("Transfer-Encoding", [])
    if encodings:
        if lengths or [value.strip().lower() for value in encodings] != ["chunked"]:
            raise ValueError("invalid OIDC response framing")
        return await _chunks(reader)
    if lengths:
        if len(lengths) != 1 or not re.fullmatch(r"[0-9]{1,10}", lengths[0].strip()):
            raise ValueError("invalid OIDC response length")
        length = int(lengths[0])
        if length > _BODY_LIMIT:
            raise ValueError("OIDC response is too large")
        return await reader.readexactly(length)
    body = bytearray()
    while data := await reader.read(min(8192, _BODY_LIMIT + 1 - len(body))):
        body.extend(data)
        if len(body) > _BODY_LIMIT:
            raise ValueError("OIDC response is too large")
    return bytes(body)


async def _chunks(reader):
    body = bytearray()
    framing = 0
    while True:
        line = await reader.readuntil(b"\r\n")
        framing += len(line) + 2
        size = line[:-2].split(b";", 1)[0]
        if framing > _HEADER_LIMIT or not re.fullmatch(rb"[0-9a-fA-F]{1,16}", size):
            raise ValueError("invalid OIDC response chunks")
        length = int(size, 16)
        if length == 0:
            while (line := await reader.readuntil(b"\r\n")) != b"\r\n":
                framing += len(line)
                if framing > _HEADER_LIMIT:
                    raise ValueError("OIDC response trailers are too large")
            return bytes(body)
        if len(body) + length > _BODY_LIMIT:
            raise ValueError("OIDC response is too large")
        body.extend(await reader.readexactly(length))
        if await reader.readexactly(2) != b"\r\n":
            raise ValueError("invalid OIDC response chunks")


async def _watch(verifier, fetcher, endpoint, interval):
    loop = asyncio.get_running_loop()
    early_at = loop.time()
    next_refresh = early_at + interval
    while True:
        now = loop.time()
        if now < early_at:
            await asyncio.sleep(early_at - now)
        else:
            await asyncio.sleep(max(0, min(_POLL, next_refresh - now)))
        unknown_key = verifier.take_refresh()
        now = loop.time()
        if now < next_refresh and not (unknown_key and now >= early_at):
            continue
        try:
            verifier.replace(await fetcher.get(endpoint))
        except _FETCH_ERRORS:
            # The verifier keeps the last good set until it expires.
            pass
        now = loop.time()
        early_at = now + min(10, interval)
        next_refresh = now + interval


@contextlib.asynccontextmanager
async def provider(config):
    """Keep the native verifier supplied with keys for the server lifetime."""
    settings = config.auth
    if settings is None:
        yield None
        return
    fetcher = task = None
    try:
        try:
            cafile = config.folder / settings.ca if settings.ca is not None else None
            fetcher = _Fetcher(ssl.create_default_context(cafile=cafile))
            uri = settings.jwks_uri
            if uri is None:
                discovery_url = settings.issuer.removesuffix("/") + "/.well-known/openid-configuration"
                discovery = json.loads(await fetcher.get(_endpoint(discovery_url, "issuer")))
                if not isinstance(discovery, dict) or discovery.get("issuer") != settings.issuer:
                    raise ValueError("OIDC discovery issuer mismatch")
                uri = discovery.get("jwks_uri")
            endpoint = _endpoint(uri, "jwks_uri")
            verifier = _native.Oidc(settings.issuer, settings.audience, settings.algorithms,
                                    settings.clock_skew, settings.max_age,
                                    settings.tenant_claim, settings.user_claim,
                                    settings.permissions_claim)
            verifier.replace(await fetcher.get(endpoint))
        except _STARTUP_ERRORS:
            raise StartupError("OIDC startup failed. Check the issuer, TLS trust and signing keys.") from None
        task = asyncio.create_task(_watch(verifier, fetcher, endpoint, settings.refresh_interval))
        yield verifier
    finally:
        if task is not None:
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)
        if fetcher is not None and fetcher.resolution is not None:
            fetcher.resolution.cancel()
            await asyncio.gather(fetcher.resolution, return_exceptions=True)
