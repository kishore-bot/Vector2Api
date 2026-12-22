"""Compare the three HTTP versions with one TLS server and curl client."""

import asyncio
import os
from pathlib import Path
from time import perf_counter, process_time_ns

from vector2 import App, query, unit


@unit(path="/")
class Check:
    @query(public=True, path="/value")
    def value(self) -> int:
        return 1


def rss_kib():
    """Read the process resident set at a sampling point."""
    return int(next(line.split()[1] for line in Path("/proc/self/status").read_text().splitlines()
                    if line.startswith("VmRSS:")))


async def batch(tls, port, protocol, expected, size=256):
    args = tls.curl(port, "/value", "--parallel", "--parallel-max", "8",
                    "--write-out", "%{http_code} %{http_version}\n")
    args[args.index("--http3-only")] = protocol
    url = args.pop()
    args.extend(["--output", "/dev/null", url] * size)
    client = await asyncio.create_subprocess_exec(*args, stdout=asyncio.subprocess.PIPE)
    data, _ = await client.communicate()
    assert client.returncode == 0 and data.splitlines() == [b"200 " + expected] * size


async def test_tcp_and_quic_cost(tls):
    duration = float(os.environ.get("VECTOR_PROTOCOL_CPU_SECONDS", "3"))
    app = App(Check, config={"server": {"http_tcp": True}, "pulse": {"enabled": False}})
    async with app.serve(**tls.files) as server:
        for protocol, version in (("--http3-only", b"3"), ("--http2", b"2"), ("--http1.1", b"1.1")):
            await batch(tls, server.port, protocol, version)
            baseline = rss_kib()
            peak = baseline
            start, cpu_start = perf_counter(), process_time_ns()
            count = 0
            while count == 0 or perf_counter() - start < duration:
                await batch(tls, server.port, protocol, version)
                count += 256
                peak = max(peak, rss_kib())
            print(f"HTTP/{version.decode()} {count} calls, {count / (perf_counter() - start):.1f} calls/s, "
                  f"{(process_time_ns() - cpu_start) / count / 1000:.2f} CPU us/call, RSS {baseline}–{peak} KiB")
