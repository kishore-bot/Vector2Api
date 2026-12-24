"""Linux checks for the benchmark-only forkserver process boundary."""

import asyncio
import contextlib
import os
import re
import signal
import sys
from pathlib import Path

import pytest
from conftest import until
from test_workers import alive


pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="requires Linux forkserver and QUIC groups")
SCRIPT = Path(__file__).with_name("perf_af_workers.py")
READY = re.compile(r"worker (\d+) ready, pid (\d+), forkserver (\d+), frozen objects (\d+)")

PEER = """
import argparse
import gc
import os
from dataclasses import dataclass
from vector2 import App, Caller, query, unit

class Store:
    pass

@dataclass
class Recent:
    pid: int
    tenant: str
    gc: bool


@unit(path="/v1/orders")
class Orders:
    @query(path="/")
    async def recent(self, caller: Caller) -> Recent:
        return Recent(os.getpid(), caller.tenant, gc.isenabled())

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--addr", required=True)
    parser.add_argument("--cert", required=True)
    parser.add_argument("--key", required=True)
    parser.add_argument("--workers", type=int, required=True)
    args = parser.parse_args()
    host, _, port = args.addr.rpartition(":")
    tokens = {"demo-blue": Caller("blue"), "demo-green": Caller("green")}
    App(Orders, provide=[Store()], tokens=tokens).run(
        host, int(port), cert=args.cert, key=args.key, workers=args.workers,
    )
"""


@contextlib.asynccontextmanager
async def _started(tmp_path, tls, launcher, workers):
    peer = tmp_path / "peer.py"
    peer.write_text(PEER)
    out = tmp_path / "out"
    with out.open("w") as log:
        process = await asyncio.create_subprocess_exec(
            sys.executable, SCRIPT, "--peer", peer, "--launcher", launcher,
            "--workers", str(workers), "--cert", tls.cert, "--key", tls.key, "--report-workers",
            stdout=log, stderr=log, start_new_session=True,
        )
    try:
        await until(lambda: "listening on" in out.read_text() or process.returncode is not None, 15)
        text = out.read_text()
        port = re.search(r"listening on https://127\.0\.0\.1:(\d+)", text)
        assert port, text
        yield process, out, int(port[1])
    finally:
        if process.returncode is None:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGKILL)
        await process.wait()


def _reported(out):
    return {int(seat): (int(pid), int(parent), int(frozen)) for seat, pid, parent, frozen in READY.findall(out.read_text())}


def _socket_inodes(pid):
    inodes = set()
    for fd in Path(f"/proc/{pid}/fd").iterdir():
        with contextlib.suppress(FileNotFoundError):
            link = os.readlink(fd)
            if link.startswith("socket:["):
                inodes.add(link[8:-1])
    return inodes


async def _requests(tls, port, count):
    replies = await asyncio.gather(*(tls.get(port, "/v1/orders", token="demo-green") for _ in range(count)))
    assert {reply.status for reply in replies} == {200}
    bodies = [reply.json for reply in replies]
    assert {body["tenant"] for body in bodies} == {"green"}
    assert {body["gc"] for body in bodies} == {True}
    return {body["pid"] for body in bodies}


@pytest.mark.parametrize("launcher", ["exec", "forkserver", "forkserver-freeze"])
async def test_single_worker_serves_and_drains(tmp_path, tls, launcher):
    async with _started(tmp_path, tls, launcher, workers=1) as (process, out, port):
        assert len(await _requests(tls, port, 1)) == 1
        process.terminate()
        assert await asyncio.wait_for(process.wait(), 15) == 0, out.read_text()
        assert out.read_text().count("0 requests cut off") == 1


@pytest.mark.parametrize("launcher", ["forkserver", "forkserver-freeze"])
async def test_forkserver_routes_and_replaces_only_the_failed_seat(tmp_path, tls, launcher):
    async with _started(tmp_path, tls, launcher, workers=4) as (process, out, port):
        reported = _reported(out)
        assert sorted(reported) == [0, 1, 2, 3]
        workers = {pid for pid, _, _ in reported.values()}
        (forkserver,) = {parent for _, parent, _ in reported.values()}
        assert {bool(frozen) for _, _, frozen in reported.values()} == {launcher == "forkserver-freeze"}
        assert await _requests(tls, port, 60) == workers

        listeners = {
            line.split()[9]
            for line in Path("/proc/net/udp").read_text().splitlines()[1:]
            if line.split()[1].endswith(f":{port:04X}")
        }
        assigned = [_socket_inodes(pid) & listeners for pid in workers]
        assert len(listeners) == 4
        assert all(len(sockets) == 1 for sockets in assigned)
        assert set.union(*assigned) == listeners
        assert not (_socket_inodes(forkserver) & listeners)

        victim = reported[1][0]
        os.kill(victim, signal.SIGKILL)
        await until(lambda: _reported(out)[1][0] != victim)
        current = _reported(out)
        assert current[1][1:] == reported[1][1:]
        assert all(current[seat] == reported[seat] for seat in (0, 2, 3))
        serving = {pid for pid, _, _ in current.values()}
        assert await _requests(tls, port, 60) == serving
        process.terminate()
        assert await asyncio.wait_for(process.wait(), 15) == 0, out.read_text()
        assert out.read_text().count("0 requests cut off") == 4
        await until(lambda: not any(map(alive, serving | {forkserver})))
