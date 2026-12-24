"""A TLS/HTTP1.1 front for the HTTP/3 engine, so independent HTTP/1.1 clients can reach it.

Each request is sent to the engine by `curl --http3-only` (curl's own QUIC stack, not our code), and
the answer is copied back. The official clients (httpx based SDKs, owslib, the UTCP client) talk to
this front over TLS with the dev certificate. Test helper only: it is not part of the product.
"""

import shutil
import ssl
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

_FORWARD = ("authorization", "content-type", "accept", "traceparent", "x-request-id")
_HOP = frozenset({"connection", "keep-alive", "transfer-encoding", "content-length", "date", "server"})


def curl_with_http3() -> bool:
    """True when the `curl` on PATH was built with HTTP/3 (ngtcp2 or quiche)."""
    exe = shutil.which("curl")
    if exe is None:
        return False
    version = subprocess.run([exe, "-V"], capture_output=True, text=True, timeout=30).stdout
    return "HTTP3" in version


class H3Front:
    """Serve `origin` (an https://127.0.0.1:port engine URL) as https://127.0.0.1:<port>."""

    def __init__(self, origin: str, engine_cert: str, front_cert: str, front_key: str, port: int):
        self.origin = origin
        self.cert = engine_cert  # curl trusts the engine's certificate
        cert, key = front_cert, front_key  # clients see the front's certificate
        self.work = Path(tempfile.mkdtemp(prefix="h3front-"))
        self.calls = 0
        front = self
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(cert, key)

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def _relay(self):
                length = int(self.headers.get("content-length") or 0)
                body = self.rfile.read(length) if length else b""
                headers = {k: v for k, v in self.headers.items() if k.lower() in _FORWARD}
                status, out_headers, data = front.forward(self.command, self.path, headers, body)
                self.send_response(status)
                for name, value in out_headers:
                    self.send_header(name, value)
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            do_GET = do_POST = do_PUT = do_DELETE = do_HEAD = _relay

        self.server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
        self.server.socket = ctx.wrap_socket(self.server.socket, server_side=True)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def port(self) -> int:
        return self.server.server_address[1]

    @property
    def base(self) -> str:
        return f"https://127.0.0.1:{self.port}"

    def start(self) -> "H3Front":
        self.thread.start()
        return self

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()

    def forward(self, method: str, path: str, headers: dict, body: bytes):
        """One request to the engine over HTTP/3. Returns (status, headers, body)."""
        self.calls += 1
        head, data = self.work / f"head{self.calls}", self.work / f"body{self.calls}"
        cmd = ["curl", "--http3-only", "-sS", "--cacert", self.cert, "-X", method,
               "-D", str(head), "-o", str(data), "-w", "%{http_code}"]
        for name, value in headers.items():
            cmd += ["-H", f"{name}: {value}"]
        if body:
            payload = self.work / f"payload{self.calls}"
            payload.write_bytes(body)
            cmd += ["--data-binary", f"@{payload}"]
        cmd.append(self.origin + path)
        done = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
        if done.returncode != 0:
            return 502, [("content-type", "text/plain")], done.stderr.encode()[:500]
        status = int(done.stdout.strip() or 502)
        out = []
        for line in head.read_text(encoding="latin-1").splitlines()[-200:]:
            if ":" in line and not line.startswith("HTTP/"):
                name, value = line.split(":", 1)
                if name.strip().lower() not in _HOP:
                    out.append((name.strip().lower(), value.strip()))
        if not any(name == "content-type" for name, _ in out):
            out.append(("content-type", "application/octet-stream"))
        return status, out, data.read_bytes()


def free_port() -> int:
    """A TCP port that is free right now, for the front."""
    import socket

    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


async def fronted(make_app):
    """Async context manager: serve the app over HTTP/3 and front it over HTTPS.

    `make_app(base)` builds the App; `base` is the front's https origin, known before the app is built
    (the A2A card and the UTCP manual name it). Yields (base, certificate path for clients to trust).
    The front's certificate is also trusted by aiohttp's default context, which the UTCP plugin uses.
    """
    import os
    from contextlib import asynccontextmanager

    from vector2.api.certificate import dev_certificate
    from vector2.testing import TestApp

    @asynccontextmanager
    async def run():
        port = free_port()
        base = f"https://127.0.0.1:{port}"
        # The folder with the front's certificate goes away with the front.
        with tempfile.TemporaryDirectory(prefix="front-cert-") as folder:
            async with TestApp(make_app(base)) as engine:
                origin, engine_cert = engine._endpoint
                front_cert, front_key = dev_certificate(Path(folder))
                front = H3Front(origin, str(engine_cert), str(front_cert), str(front_key), port).start()
                import aiohttp.connector

                aiohttp.connector._SSL_CONTEXT_VERIFIED.load_verify_locations(cafile=str(front_cert))
                saved = {name: os.environ.get(name) for name in ("SSL_CERT_FILE", "REQUESTS_CA_BUNDLE")}
                os.environ["SSL_CERT_FILE"] = os.environ["REQUESTS_CA_BUNDLE"] = str(front_cert)
                try:
                    yield base, str(front_cert)
                finally:
                    front.stop()
                    for name, value in saved.items():
                        if value is None:
                            os.environ.pop(name, None)
                        else:
                            os.environ[name] = value

    return run()
