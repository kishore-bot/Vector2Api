"""WebDAV under attack on the served app: paths out of the folder, other tenants, missing
rights, and a PUT that is cut off half way. Needs the modules `files` and `local` installed
and VECTOR2_TEST_STORAGE set; otherwise it is skipped."""

import asyncio
import contextlib
import os
import socket
import ssl
import time

import pytest

if not os.environ.get("VECTOR2_TEST_STORAGE"):
    pytest.skip("VECTOR2_TEST_STORAGE is not set", allow_module_level=True)

from vector2 import App, Caller  # noqa: E402
from conftest import TCP  # noqa: E402

BOTH = ["files:read", "files:write"]
RUN = os.getpid()
TOKENS = {
    "ann": Caller(tenant=f"dav-a-{RUN}", user_id="ann", permissions=BOTH),
    "eve": Caller(tenant=f"dav-b-{RUN}", user_id="eve", permissions=BOTH),
    "reader": Caller(tenant=f"dav-a-{RUN}", user_id="rea", permissions=["files:read"]),
    "writer": Caller(tenant=f"dav-a-{RUN}", user_id="wri", permissions=["files:write"]),
}
CONFIG = TCP + '[modules]\nuse = ["files", "local"]\n[files]\ndav = "/dav"\n[storage]\nkind = "local"\n'
OLD = b"the whole old file\n" * 100


def h2_field(name, value):
    """One header as a literal without Huffman, so that no HPACK library is needed."""
    def text(data):
        size, head = len(data), bytearray()
        if size < 127:
            head.append(size)
        else:
            head.append(127)
            size -= 127
            while size >= 128:
                head.append(size % 128 + 128)
                size //= 128
            head.append(size)
        return bytes(head) + data

    return b"\x00" + text(name.encode()) + text(value.encode())


def h2_frame(kind, flags, stream, payload=b""):
    return len(payload).to_bytes(3, "big") + bytes([kind, flags]) + stream.to_bytes(4, "big") + payload


def h2_send(port, method, path, headers, body=b"", *, end="close"):
    """One HTTP/2 request without content-length. `end`: "whole" ends the body, "cancel"
    resets the stream half way, "close" leaves."""
    context = ssl.create_default_context()
    context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
    context.set_alpn_protocols(["h2"])
    fields = [(":method", method), (":scheme", "https"), (":authority", f"127.0.0.1:{port}"), (":path", path), *headers]
    with context.wrap_socket(socket.create_connection(("127.0.0.1", port), timeout=10)) as wire:
        assert wire.selected_alpn_protocol() == "h2"
        head = h2_frame(1, 4 if body or end != "whole" else 5, 1, b"".join(h2_field(*pair) for pair in fields))
        wire.sendall(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n" + h2_frame(4, 0, 0) + head)
        if body:
            wire.sendall(h2_frame(0, 1 if end == "whole" else 0, 1, body))
        time.sleep(0.15)
        if end == "cancel":
            wire.sendall(h2_frame(3, 0, 1, (8).to_bytes(4, "big")))
        wire.settimeout(0.3)
        try:
            while wire.recv(65536):
                pass
        except OSError:
            pass


def h1_cut(port, head, body):
    context = ssl.create_default_context()
    context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
    with context.wrap_socket(socket.create_connection(("127.0.0.1", port), timeout=10)) as wire:
        wire.sendall("\r\n".join([*head, "", ""]).encode() + body)
        time.sleep(0.15)


async def test_paths_tenants_rights_and_cut_uploads(serving):
    async with serving(App(tokens=TOKENS, config=CONFIG)) as (client, _):
        async def ask(who, method, path, body=None, **headers):
            sent = client.bearer(who) if who else {}
            sent.update({name.replace("_", "-"): value for name, value in headers.items()})
            return await asyncio.to_thread(client.send, method, path, body, sent)

        assert (await ask("ann", "PUT", "/dav/keep.txt", OLD)).status == 201

        # Out of the folder, into the parts of uploads, odd names.
        bad = ["%2e%2e/x", "a%2f..%2f..%2fx", "..%5c..%5cx", "a%00b", "_uploads/x", "_UPLOADS/x", ".env", "c%3ax", "a//b"]
        for name in bad:
            for method in ["GET", "PUT", "DELETE"]:
                got = await ask("ann", method, f"/dav/{name}", "x" if method == "PUT" else None)
                assert got.status in (400, 403, 404, 422), (method, name, got.status, got.body)
            got = await ask("ann", "COPY", "/dav/keep.txt", destination=f"/dav/{name}")
            assert got.status in (400, 403, 404, 422), (name, got.status, got.body)
        for target in ["http://evil.example/dav/x", "//evil.example/dav/x", "ftp://127.0.0.1/dav/x", "/davx/x", "/x"]:
            got = await ask("ann", "COPY", "/dav/keep.txt", destination=target)
            assert got.status in (400, 403, 404, 422), (target, got.status, got.body)
        for target, status in [("/dav/keep.txt", 403), ("/dav/", 403), ("/dav/keep.txt/in", 403)]:
            assert (await ask("ann", "MOVE", "/dav/keep.txt", destination=target)).status == status, target
        assert (await ask("ann", "PROPFIND", "/dav/", depth="infinity")).status == 403
        # The server may answer and close before the whole body is out.
        with contextlib.suppress(BrokenPipeError, ConnectionResetError):
            assert (await ask("ann", "PROPFIND", "/dav/", "x" * 70_000, depth="0")).status == 413

        # Another tenant sees nothing of it.
        assert (await ask("eve", "GET", "/dav/keep.txt")).status == 404
        assert (await ask("eve", "DELETE", "/dav/keep.txt")).status == 404
        assert (await ask("eve", "COPY", "/dav/keep.txt", destination="/dav/mine.txt")).status == 404
        listed = await ask("eve", "PROPFIND", "/dav/", depth="1")
        assert listed.status == 207 and b"keep" not in listed.body

        # Each method needs its right, and a signed-in user.
        writes = ["PUT", "DELETE", "MKCOL", "COPY", "MOVE", "PROPPATCH", "LOCK", "UNLOCK"]
        reads = ["GET", "PROPFIND", "OPTIONS"]
        for who, methods, status in [("reader", writes, 403), ("writer", reads, 403), (None, writes + reads, 401)]:
            for method in methods:
                got = await ask(who, method, "/dav/keep.txt", destination="/dav/other.txt")
                assert got.status == status, (who, method, got.status, got.body)

        # A PUT that does not end leaves the old file.
        port = client.port
        token = [("authorization", "Bearer ann")]
        # More than the 8 uploads that storage keeps open for a tenant: each one that is
        # given up must give its place back at once.
        for _ in range(8):
            for end in ["cancel", "close"]:
                await asyncio.to_thread(h2_send, port, "PUT", "/dav/keep.txt", token, b"half", end=end)
        start = ["PUT /dav/keep.txt HTTP/1.1", "Host: a", "Authorization: Bearer ann"]
        await asyncio.to_thread(h1_cut, port, [*start, "Content-Length: 100"], b"half")
        await asyncio.to_thread(h1_cut, port, [*start, "Transfer-Encoding: chunked"], b"4\r\nhalf\r\n")
        await asyncio.sleep(1)
        assert (await ask("ann", "GET", "/dav/keep.txt")).body == OLD
        # The client above does send a file, when the body ends.
        await asyncio.to_thread(h2_send, port, "PUT", "/dav/two.txt", token, b"whole", end="whole")
        assert (await ask("ann", "GET", "/dav/two.txt")).body == b"whole"

        # Over HTTP/2 the host is in `:authority`: another host is refused there too.
        away = [*token, ("destination", "https://evil.example/dav/moved.txt")]
        await asyncio.to_thread(h2_send, port, "MOVE", "/dav/two.txt", away, end="whole")
        assert (await ask("ann", "GET", "/dav/two.txt")).body == b"whole"
        home = [*token, ("destination", f"https://127.0.0.1:{port}/dav/moved.txt")]
        await asyncio.to_thread(h2_send, port, "MOVE", "/dav/two.txt", home, end="whole")
        assert (await ask("ann", "GET", "/dav/moved.txt")).body == b"whole"
