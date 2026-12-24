"""Release-wheel smoke probe for the first response on a new TLS connection."""

import asyncio
import json
import socket
import ssl
import tempfile
import time
from pathlib import Path

from vector2 import App, query, unit
from vector2.api.certificate import dev_certificate
from vector2.core.osfs import selector_loop_factory


@unit(path="/")
class Probe:
    @query(public=True, path="/health")
    def health(self) -> bool:
        return True


def first_response(port: int, context: ssl.SSLContext) -> tuple[float, float]:
    with socket.create_connection(("127.0.0.1", port), timeout=3) as raw:
        raw.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        handshake = time.perf_counter()
        with context.wrap_socket(raw, server_hostname="localhost") as client:
            started = time.perf_counter()
            client.sendall(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            received = client.recv(4096)
            if not received.startswith(b"HTTP/1.1 200 "):
                raise RuntimeError("The installed wheel did not return HTTP/1.1 200.")
            return (started - handshake) * 1000, (time.perf_counter() - started) * 1000


def peak_rss_kib():
    try:
        for line in Path("/proc/self/status").read_text().splitlines():
            if line.startswith("VmHWM:"):
                return int(line.split()[1])
    except OSError:
        pass
    return None


async def main() -> int:
    with tempfile.TemporaryDirectory(prefix="vector-first-") as folder:
        cert, key = dev_certificate(Path(folder))
        context = ssl.create_default_context(cafile=str(cert))
        started = time.perf_counter()
        app = App(Probe, config={"server": {"http_tcp": True}})
        async with app.serve(cert=cert, key=key, persist_pulse=False) as server:
            ready = (time.perf_counter() - started) * 1000
            samples = [await asyncio.to_thread(first_response, server.port, context) for _ in range(8)]
            peak = peak_rss_kib()
    handshakes, times = zip(*samples, strict=True)
    print(json.dumps({
        "ready_ms": round(ready, 3),
        "tls_handshake_ms": [round(value, 3) for value in handshakes],
        "first_response_ms": [round(value, 3) for value in times],
        "peak_rss_kib": peak,
    }))
    # Match P85's sensitivity to the 40 ms delayed-ACK regression. Report
    # startup and memory as trend measurements on shared CI runners.
    return int(min(times) >= 30)


if __name__ == "__main__":
    raise SystemExit(asyncio.run(main(), loop_factory=selector_loop_factory()))
