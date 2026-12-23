"""HTTP/1.1 keep-alive on the TLS TCP listener, checked with curl and a raw TLS client."""

import asyncio
import socket
import ssl
import sys
import time

import pytest

from vector2 import App, Limits, query, unit

linux = pytest.mark.skipif(sys.platform != "linux", reason="needs Linux sockets")


@unit(path="/")
class Operations:
    @query(public=True, path="/health")
    def health(self) -> bool:
        return True


def http11_curl(tls, port, *urls):
    """One curl call for several URLs. With `%{num_connects}` after each one,
    a reused connection reports 0 for every URL after the first."""
    command = [
        "curl", "-s", "--http1.1", "--max-time", "20", "--cacert", tls.cert,
        "--resolve", f"localhost:{port}:127.0.0.1",
    ]
    for url in urls:
        command += ["-o", "/dev/null", "-w", "%{num_connects} %{http_code}\\n", url]
    return command


class RawHttp11:
    """A TLS client that speaks HTTP/1.1 by hand and reads one answer at a time."""

    def __init__(self, tls, port):
        context = ssl.create_default_context(cafile=tls.cert)
        context.set_alpn_protocols(["http/1.1"])
        raw = socket.create_connection(("127.0.0.1", port), timeout=10)
        self.sock = context.wrap_socket(raw, server_hostname="localhost")
        assert self.sock.selected_alpn_protocol() == "http/1.1"

    def get(self, path="/health"):
        self.sock.sendall(f"GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n".encode())
        head = b""
        while not head.endswith(b"\r\n\r\n"):
            byte = self.sock.recv(1)
            assert byte, "the server closed the connection before the head"
            head += byte
        lines = head.decode().lower().split("\r\n")
        length = next(int(line.split(":", 1)[1]) for line in lines if line.startswith("content-length:"))
        body = b""
        while len(body) < length:
            body += self.sock.recv(length - len(body))
        return lines[0], lines, body

    def closed_within(self, seconds):
        """True when the server closes the connection within `seconds`."""
        self.sock.settimeout(seconds)
        try:
            return self.sock.recv(1) == b""
        except TimeoutError:
            return False
        except OSError:
            return True

    def close(self):
        self.sock.close()


async def test_curl_reuses_one_connection_for_two_urls(tls):
    app = App(Operations, config={"server": {"http_tcp": True}})
    async with app.serve(**tls.files) as server:
        command = http11_curl(tls, server.port, f"https://localhost:{server.port}/health",
                              f"https://localhost:{server.port}/health")
        process = await asyncio.create_subprocess_exec(*command, stdout=asyncio.subprocess.PIPE)
        out, _ = await process.communicate()
        assert process.returncode == 0
        assert out.decode().split() == ["1", "200", "0", "200"]


@linux
async def test_an_http11_keep_alive_connection_is_closed_after_idle_timeout(tls):
    app = App(Operations, config={"server": {"http_tcp": True}}, limits=Limits(idle_timeout=0.5))
    async with app.serve(**tls.files) as server:
        client = await asyncio.to_thread(RawHttp11, tls, server.port)
        try:
            status, _, body = await asyncio.to_thread(client.get)
            assert status.startswith("http/1.1 200") and body == b"true"
            started = time.monotonic()
            assert await asyncio.to_thread(client.closed_within, 8), "an idle connection must close"
            assert time.monotonic() - started < 6
        finally:
            client.close()
