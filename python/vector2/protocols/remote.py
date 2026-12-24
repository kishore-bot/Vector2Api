"""Remote calls for protocol clients: HTTPS only, a host allowlist, short timeouts, bounded replies.

Same rules as the P49 MCP client: HTTPS only, no userinfo, no redirects, timeout 30 seconds
at most, and a response size limit of 256 KiB. The network work is done by `vector2.web.client.Client`
(a checked destination address, no private networks unless the caller allows them).
"""

import json
from collections.abc import Mapping
from typing import NamedTuple
from urllib.parse import urlsplit

from vector2.web.client import Client, Response

MAX_TIMEOUT = 30.0
MAX_RESPONSE = 256 * 1024
MAX_HOSTS = 32
MAX_TEXT = 32768  # characters of text an answer may carry


class RemoteError(Exception):
    """A remote call was refused or failed. The message is safe to show."""


class RemoteStatus(RemoteError):
    """The remote host answered with a status outside 2xx. Only the number is kept."""

    def __init__(self, status: int):
        super().__init__(f"The remote host answered {status}.")
        self.status = status


class Reply(NamedTuple):
    """One answer: its media type, its body and the few protocol headers we read (lower case names)."""

    media: str
    body: bytes
    headers: Mapping[str, str]


def checked_url(url: str, allowed_hosts: frozenset[str]) -> str:
    """Accept one absolute HTTPS URL whose host is on the allowlist."""
    if type(url) is not str or len(url) > 2048:
        raise RemoteError("Use an absolute HTTPS URL of at most 2048 characters.")
    try:
        parts = urlsplit(url)
        port = parts.port
    except ValueError:
        raise RemoteError("Use a valid HTTPS URL.") from None
    if (parts.scheme != "https" or not parts.hostname or parts.username is not None
            or parts.password is not None or parts.fragment or (port not in (None, 443))):
        raise RemoteError("Use an HTTPS URL without credentials, a fragment or a custom port.")
    if parts.hostname.lower() not in allowed_hosts:
        raise RemoteError("The host is not on the configured allowlist.")
    return url


class RemoteClient:
    """Send GET and JSON POST requests to allowlisted HTTPS hosts only."""

    def __init__(self, allowed_hosts, *, timeout: float = 10.0, transport=None, resolve=None,
                 allow_private: bool = False):  # allow_private: tests with a loopback server only
        hosts = frozenset(host.lower() for host in allowed_hosts)
        if not 0 < len(hosts) <= MAX_HOSTS or not 0 < timeout <= MAX_TIMEOUT:
            raise ValueError("Allow 1 to 32 hosts and a timeout of up to 30 seconds")
        self._hosts = hosts
        kwargs = {"timeout": timeout, "retries": 0, "max_redirects": 0, "max_response": MAX_RESPONSE,
                  "allow_private": allow_private}
        if transport is not None:
            kwargs["transport"] = transport
        if resolve is not None:
            kwargs["resolve"] = resolve
        self._client = Client(**kwargs)

    async def get(self, url: str, *, token: str | None = None,
                  headers: Mapping[str, str] | None = None) -> bytes:
        return await self._send("GET", url, None, token, headers)

    async def post_json(self, url: str, body: object, *, token: str | None = None,
                        headers: Mapping[str, str] | None = None) -> bytes:
        try:
            data = json.dumps(body, allow_nan=False, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        except (ValueError, TypeError, RecursionError):
            raise RemoteError("Send a finite JSON body.") from None
        if len(data) > MAX_RESPONSE:
            raise RemoteError("Keep the request body within 256 KiB.")
        return await self._send("POST", url, data, token, headers)

    async def post_message(self, url: str, body: object, *, token: str | None = None,
                           headers: Mapping[str, str] | None = None) -> Reply:
        """POST one JSON-RPC message. The answer is JSON or one text/event-stream."""
        try:
            data = json.dumps(body, allow_nan=False, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        except (ValueError, TypeError, RecursionError):
            raise RemoteError("Send a finite JSON body.") from None
        if len(data) > MAX_RESPONSE:
            raise RemoteError("Keep the request body within 256 KiB.")
        return await self._exchange("POST", url, data, token, headers, events=True)

    async def _send(self, method: str, url: str, body: bytes | None, token: str | None,
                    extra: Mapping[str, str] | None = None) -> bytes:
        return (await self._exchange(method, url, body, token, extra)).body

    async def _exchange(self, method: str, url: str, body: bytes | None, token: str | None,
                        extra: Mapping[str, str] | None = None, *, events: bool = False) -> Reply:
        checked = checked_url(url, self._hosts)
        headers = {"accept": "application/json, text/event-stream" if events else "application/json"}
        for key, value in (extra or {}).items():
            # Only plain, short header values: no line breaks, no field that could replace the auth header.
            if (type(key) is not str or type(value) is not str or not key.startswith(("mcp-", "a2a-")) or len(value) > 128
                    or not value.isascii() or not value.isprintable()):
                raise RemoteError("Send only short protocol header values.")
            headers[key] = value
        if body is not None:
            headers["content-type"] = "application/json"
        if token is not None:
            if type(token) is not str or not token or len(token) > 4096 or any(ch.isspace() for ch in token):
                raise RemoteError("Use a bearer token without spaces.")
            headers["authorization"] = f"Bearer {token}"
        try:
            reply: Response = await self._client.request(method, checked, headers=headers, body=body)
        except Exception:
            raise RemoteError("The remote call failed or hit its limits.") from None
        if not 200 <= reply.status < 300:
            raise RemoteStatus(reply.status)
        if len(reply.body) > MAX_RESPONSE:
            raise RemoteError("The remote reply is larger than 256 KiB.")
        lower = {name.lower(): value for name, value in reply.headers.items()}
        media = lower.get("content-type", "").split(";", 1)[0].strip().lower()
        kept = {name: lower[name] for name in ("mcp-session-id",) if name in lower}
        return Reply(media, reply.body, kept)
