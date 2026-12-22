"""Run explicitly with uv run pytest -qs tests/bench_auth.py."""

import asyncio
from statistics import median, quantiles

import pytest
from test_auth import auth_material, provider

from vector2 import App, Caller, query, unit

WARMUP = 20
SAMPLES = 200


@unit(path="/")
class Benchmark:
    @query
    def identity(self, caller: Caller) -> str:
        return caller.tenant


@pytest.mark.parametrize("mode", ["fixed", "jwt"])
async def test_reused_http3_connection(tls, provider, mode, monkeypatch):
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    if mode == "fixed":
        token = "auth-benchmark-fixed"
        app = App(Benchmark, config={}, tokens={token: Caller("blue")})
    else:
        token = provider.token()
        app = App(Benchmark, config=provider.config())

    async with app.serve(**tls.files) as server:
        url = f"https://localhost:{server.port}/identity"
        command = tls.curl(
            server.port, "/identity", "-H", "@-", "-w",
            "\t%{response_code}\t%{time_starttransfer}\t%{num_connects}\n",
        )
        process = await asyncio.create_subprocess_exec(
            *command, *([url] * (WARMUP + SAMPLES - 1)),
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL,
        )
        try:
            async with asyncio.timeout(30):
                out, _ = await process.communicate(f"Authorization: Bearer {token}\n".encode())
        finally:
            if process.returncode is None:
                process.kill()
                await process.wait()
        if process.returncode:
            pytest.fail(f"benchmark HTTP/3 client failed ({process.returncode})", pytrace=False)

    lines = out.decode().splitlines()
    assert len(lines) == WARMUP + SAMPLES
    times = []
    for index, line in enumerate(lines):
        body, status, seconds, connects = line.split("\t")
        if body != '"blue"' or status != "200":
            pytest.fail(f"benchmark reply {index} failed (status {status})", pytrace=False)
        if index >= WARMUP:
            assert connects == "0"
            times.append(float(seconds) * 1000)
    p95 = quantiles(times, n=100, method="inclusive")[94]
    print(
        f"{mode}: {SAMPLES} sequential HTTP/3 requests, {WARMUP} warmups, "
        f"reused connection, TTFB median {median(times):.3f} ms, p95 {p95:.3f} ms"
    )
