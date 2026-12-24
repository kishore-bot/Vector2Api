"""Benchmark: `@stream` fan-out of one SharedFlow to N listeners.

Two variants, run alternately:
- native: overflow="drop_oldest". Rust encodes each item once and queues shared bytes.
- python: overflow="wait". The per-listener Python path: each listener encodes its own copy.

Run by hand (not part of the test suite):
    python tests/bench_flow_fanout.py --listeners 1 100 1000 --items 2000 --rounds 3

The clients are Python HTTP/1.1 readers over TLS in the same loop, so the client's
cost is in both variants. This machine is busy with other agents. Compare the two
variants in one run only.
"""

import argparse
import asyncio
import re
import ssl
import statistics
import subprocess
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

from vector2 import App, SharedFlow, stream, unit

ITEM = re.compile(rb'"n":')


@dataclass
class Item:
    n: int
    text: str


def make_cert(directory: Path) -> tuple[str, str]:
    cert, key = str(directory / "cert.pem"), str(directory / "key.pem")
    subprocess.run(
        [
            "openssl", "req", "-x509", "-newkey", "ec", "-nodes", "-days", "1",
            "-pkeyopt", "ec_paramgen_curve:prime256v1", "-subj", "/CN=localhost",
            "-addext", "subjectAltName=DNS:localhost", "-keyout", key, "-out", cert,
        ],
        check=True,
        capture_output=True,
    )
    return cert, key


async def listener(port: int, cafile: str, want: int) -> float:
    """Reads until `want` items arrived. Returns the time when the last one came."""
    context = ssl.create_default_context(cafile=cafile)
    reader, writer = await asyncio.open_connection("localhost", port, ssl=context)
    writer.write(b"GET /feed/feed HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
    await writer.drain()
    seen, tail = 0, b""
    while seen < want:
        chunk = await reader.read(1 << 16)
        if not chunk:
            break
        data = tail + chunk
        seen += len(ITEM.findall(data))
        tail = data[-3:]  # a 4-byte marker cut at the edge is found once, in the next read
    writer.close()
    if seen != want:
        raise RuntimeError(f"a listener got {seen} of {want} items")
    return time.perf_counter()


async def run(variant: str, listeners: int, items: int, cert: str, key: str, cafile: str) -> tuple[float, float]:
    """Returns (seconds until every listener had every item, seconds spent in emit)."""
    if variant == "native":
        bus = SharedFlow(buffer=items, overflow="drop_oldest", max_listeners=listeners)
    else:
        bus = SharedFlow(buffer=64, overflow="wait", max_listeners=listeners)

    @unit
    class Feed:
        @stream(public=True)
        def feed(self) -> SharedFlow[Item]:
            return bus

    async with App(Feed, config={"server": {"http_tcp": True}}).serve(cert=cert, key=key) as server:
        clients = [asyncio.ensure_future(listener(server.port, cafile, items)) for _ in range(listeners)]
        try:
            async with asyncio.timeout(120):
                while bus.listeners < listeners:
                    await asyncio.sleep(0.005)
        except TimeoutError:
            raise RuntimeError(f"only {bus.listeners} of {listeners} listeners attached") from None
        text = "x" * 80
        started = time.perf_counter()
        emit_time = 0.0
        for n in range(items):
            step = time.perf_counter()
            await bus.emit(Item(n, text))
            emit_time += time.perf_counter() - step
        bus.close()
        async with asyncio.timeout(300):
            ends = await asyncio.gather(*clients)
        return max(ends) - started, emit_time


async def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--listeners", type=int, nargs="+", default=[1, 100, 1000])
    parser.add_argument("--items", type=int, default=2000)
    parser.add_argument("--rounds", type=int, default=3)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        cert, key = make_cert(Path(directory))
        for listeners in args.listeners:
            times = {"native": [], "python": []}
            for _ in range(args.rounds):
                for variant in ("native", "python"):
                    total, emit = await run(variant, listeners, args.items, cert, key, cert)
                    times[variant].append((total, emit))
            for variant, samples in times.items():
                totals = [t for t, _ in samples]
                emits = [e for _, e in samples]
                deliveries = listeners * args.items
                print(
                    f"{variant:6} listeners={listeners:5} items={args.items} "
                    f"median total={statistics.median(totals):.3f}s "
                    f"deliveries/s={deliveries / statistics.median(totals):,.0f} "
                    f"median emit={statistics.median(emits):.3f}s"
                )


if __name__ == "__main__":
    asyncio.run(main())
