"""`App.run(workers=n)`, started as a program as a user would start it."""

import asyncio
import contextlib
import json
import os
import re
import signal
import socket
import ssl
import sys
import time
from pathlib import Path

import pytest
from conftest import until
from vector2.runtime.supervisor import Supervisor

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="uses POSIX signals and forked worker processes")
PROGRAM = """
import asyncio, os, sys, time
from dataclasses import dataclass
from pathlib import Path
from vector2 import App, Rate, query, unit

HERE = Path(sys.argv[1])

@dataclass
class Worker:
    pid: str
    blocked: str
    seat: str


@unit
class Info:
    @query(public=True)
    async def worker(self) -> Worker:
        blocked = next(x for x in open("/proc/self/status") if x.startswith("SigBlk"))
        return Worker(str(os.getpid()), str(int(blocked.split()[1], 16)), os.environ.get("VECTOR2_SEAT", "none"))

    @query(public=True)
    async def slow(self) -> str:
        (HERE / "slow").touch()
        await asyncio.sleep(1)
        return "done"

    @query(public=True)
    async def stuck(self) -> str:
        (HERE / "stuck").touch()
        await asyncio.sleep(60)
        return "never"

@unit
class Quota:
    @query(public=True, rate=Rate(100, per="minute"))
    def burst(self) -> int:
        return os.getpid()

if (HERE / "broken").exists():
    sys.exit(3)
if (HERE / "hang").exists():
    (HERE / "hanging").touch()
    time.sleep(60)
if __name__ == "__main__":
    config = {"server": {"http_tcp": True}} if (HERE / "tcp").exists() else None
    units = (Info, Quota) if (HERE / "rate").exists() else (Info,)
    App(*units, config=config).run(port=int(sys.argv[4]), cert=sys.argv[2], key=sys.argv[3], workers=int(sys.argv[5]))
"""


class Program:
    def __init__(self, process, out: Path, folder: Path):
        self.process = process
        self.out = out
        self.folder = folder

    @property
    def text(self) -> str:
        return self.out.read_text()

    @property
    def port(self) -> int:
        return int(re.search(r"listening on https://127\.0\.0\.1:(\d+)", self.text)[1])

    def children(self) -> set[int]:
        pid = self.process.pid
        return {int(x) for x in Path(f"/proc/{pid}/task/{pid}/children").read_text().split()}


def alive(pid: int) -> bool:
    """Whether the process still runs. One that nobody has reaped does not."""
    try:
        return Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()[0] != "Z"
    except FileNotFoundError, ProcessLookupError:
        return False


@contextlib.asynccontextmanager
async def started(folder: Path, tls, workers=2, port=0, wait=True):
    script, out = folder / "app.py", folder / "out.txt"
    script.write_text(PROGRAM)
    with out.open("w") as log:
        process = await asyncio.create_subprocess_exec(
            *(sys.executable, script, folder, tls.cert, tls.key, str(port), str(workers)),
            stdout=log,
            stderr=log,
            start_new_session=True,  # its own process group; uvloop refuses process_group
        )
    program = Program(process, out, folder)
    children = set()
    try:
        if wait:
            await until(lambda: "listening" in program.text or process.returncode is not None, 30)
            assert "listening" in program.text, program.text
            children = program.children()
        yield program
    finally:
        if process.returncode is None:
            children |= program.children()
            process.kill()
            await process.wait()
        # Workers never outlive their supervisor.
        await until(lambda: not any(map(alive, children)))


async def pids(program, tls, n=24) -> set[int]:
    replies = await asyncio.gather(*(tls.get(program.port, "/info/worker") for _ in range(n)))
    assert {r.status for r in replies} == {200}
    return {int(r.json["pid"]) for r in replies}


async def test_workers_share_the_port(tmp_path, tls):
    async with started(tmp_path, tls, workers=3) as program:
        assert program.text.count("listening") == 1
        assert await pids(program, tls, 60) == program.children()
        info = (await tls.get(program.port, "/info/worker")).json
        # Signals reach the workers, and programs they start do not think they
        # are workers too. Each has its own socket only.
        assert (info["blocked"], info["seat"]) == ("0", "none")
        # The supervisor is small: it holds no copy of the app.
        maps = Path(f"/proc/{program.process.pid}/maps").read_text()
        assert "_native" not in maps
        assert "_native" in Path(f"/proc/{info['pid']}/maps").read_text()
        program.process.terminate()
        assert await program.process.wait() == 0
        assert program.text.count("0 requests cut off") == 3
        assert program.text.endswith("stopped\n")


async def test_a_worker_has_only_its_own_listening_socket(tmp_path, tls):
    async with started(tmp_path, tls, workers=3) as program:
        tables = (Path("/proc/net/udp").read_text().splitlines())[1:]
        rows = [r.split() for r in tables]
        ours = {r[9] for r in rows if r[1].endswith(f":{program.port:04X}")}
        assert len(ours) == 3
        seen = []
        for pid in program.children():
            links = [os.readlink(fd) for fd in Path(f"/proc/{pid}/fd").iterdir()]
            seen.append({x[8:-1] for x in links if x.startswith("socket:")} & ours)
        assert sorted(map(len, seen)) == [1, 1, 1]
        assert set.union(*seen) == ours


def tcp_get(tls, port: int, path: str) -> bytes:
    """One request on a new HTTP/1.1 connection."""
    context = ssl.create_default_context(cafile=tls.cert)
    with (socket.create_connection(("127.0.0.1", port), timeout=20) as raw,
          context.wrap_socket(raw, server_hostname="localhost") as connection):
        connection.sendall(f"GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n".encode())
        answer = b""
        while part := connection.recv(65536):
            answer += part
    assert answer.startswith(b"HTTP/1.1 200"), answer
    return answer.partition(b"\r\n\r\n")[2]


async def test_workers_share_the_port_over_tcp_too(tmp_path, tls):
    (tmp_path / "tcp").touch()
    async with started(tmp_path, tls, workers=3) as program:
        assert "(HTTP/3, HTTP/2 and HTTP/1.1, 3 workers)" in program.text

        async def over_tcp(count=60) -> set[int]:
            answers = await asyncio.gather(
                *(asyncio.to_thread(tcp_get, tls, program.port, "/info/worker") for _ in range(count)))
            return {int(json.loads(answer)["pid"]) for answer in answers}

        assert await over_tcp() == program.children()
        assert await pids(program, tls, 60) == program.children()
        # Connections that come while a worker is replaced wait for the new one: none fails.
        dead = min(program.children())
        os.kill(dead, signal.SIGKILL)
        await until(lambda: not alive(dead))
        assert dead not in await over_tcp()
        # A stop finishes the running request and refuses new connections.
        slow = asyncio.create_task(asyncio.to_thread(tcp_get, tls, program.port, "/info/slow"))
        await until((tmp_path / "slow").exists)
        port = program.port
        program.process.terminate()
        assert await slow == b'"done"'
        assert await program.process.wait() == 0
        with pytest.raises(ConnectionRefusedError):
            socket.create_connection(("127.0.0.1", port), timeout=5)


async def test_two_workers_share_one_rate_across_http_versions_and_restarts(tmp_path, tls):
    (tmp_path / "tcp").touch()
    (tmp_path / "rate").touch()
    path = "/quota/burst"
    async with started(tmp_path, tls, workers=2) as program, asyncio.timeout(30):
        port = program.port
        context = ssl.create_default_context(cafile=tls.cert)

        async def over_tcp(number: int) -> tuple[int, str]:
            reader, writer = await asyncio.open_connection(
                "127.0.0.1", port, ssl=context, server_hostname="localhost",
            )
            try:
                writer.write((f"GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n"
                              f"X-Forwarded-For: 192.0.2.{number}\r\n\r\n").encode())
                await writer.drain()
                head, _, body = (await reader.read()).partition(b"\r\n\r\n")
            finally:
                writer.close()
                await writer.wait_closed()
            status = int(head.split()[1])
            if status == 429:
                retry = re.search(rb"retry-after: (\d+)", head.lower())
                assert retry and 1 <= int(retry[1]) <= 60
            return status, body.decode()

        async def over_quic() -> tuple[int, str]:
            answer = await tls.get(port, path)
            return answer.status, answer.body

        answers = await asyncio.gather(*(over_quic() for _ in range(32)), *(over_tcp(i) for i in range(168)))
        statuses = sorted(status for status, _ in answers)
        assert statuses == [200] * 100 + [429] * 100
        assert {json.loads(body) for status, body in answers if status == 200} == program.children()
        assert (await over_quic())[0] == 429

        victim = min(program.children())
        os.kill(victim, signal.SIGKILL)
        await until(lambda: len(program.children() - {victim}) == 2)
        assert await pids(program, tls) == program.children()
        assert (await over_tcp(1))[0] == 429


async def test_a_dead_worker_is_replaced(tmp_path, tls):
    async with started(tmp_path, tls) as program:
        before = program.children()
        victim = min(before)
        os.kill(victim, signal.SIGKILL)
        await until(lambda: len(program.children() - {victim}) == 2)
        assert re.search(r"worker \d was killed by signal 9, starting it again in", program.text)
        # Clients that come before the new worker is ready wait, none is lost.
        assert await pids(program, tls) == program.children()
        assert len(program.children() & before) == 1
        # Also when it ends by itself.
        os.kill(max(program.children()), signal.SIGTERM)
        await until(lambda: "ended with code 0, starting" in program.text)
        assert len(await pids(program, tls)) == 2
        program.process.terminate()
        assert await program.process.wait() == 0


@pytest.mark.parametrize("to_all", [False, True])
async def test_a_stop_finishes_running_requests(tmp_path, tls, to_all):
    """`to_all` is what systemd does. Each worker then gets the signal twice."""
    async with started(tmp_path, tls) as program:
        curl = await tls.start(program.port, "/info/slow")
        await until((tmp_path / "slow").exists)
        workers = program.children()
        os.killpg(program.process.pid, signal.SIGINT)
        if to_all:
            for pid in workers:
                os.kill(pid, signal.SIGTERM)
        assert (await curl.communicate())[0] == b'"done"'
        assert await program.process.wait() == 0
        assert not any(map(alive, workers))


async def test_a_second_stop_cuts_off(tmp_path, tls):
    async with started(tmp_path, tls) as program:
        curl = await tls.start(program.port, "/info/stuck")
        await until((tmp_path / "stuck").exists)
        program.process.terminate()
        await until(lambda: "0 requests cut off" in program.text)
        assert program.process.returncode is None
        program.process.terminate()
        # Without the second signal the worker would wait 10 seconds.
        async with asyncio.timeout(5):
            assert await program.process.wait() == 1
        assert "1 requests cut off" in program.text
        await curl.wait()
        assert curl.returncode != 0


async def test_workers_end_with_their_supervisor(tmp_path, tls):
    async with started(tmp_path, tls) as program:
        workers = program.children()
        program.process.kill()
        await program.process.wait()
        await until(lambda: not any(map(alive, workers)))


async def test_a_worker_that_cannot_start_ends_the_program(tmp_path, tls):
    bad = type(tls)(str(tmp_path / "missing.pem"), tls.key)
    begin = time.monotonic()
    async with started(tmp_path, bad, wait=False) as program:
        assert await program.process.wait() == 1
        assert "missing.pem" in program.text
        assert "ended with code 1 before it could serve" in program.text
        assert "listening" not in program.text
        assert time.monotonic() - begin < 10


async def test_a_broken_replacement_is_tried_again(tmp_path, tls):
    async with started(tmp_path, tls) as program:
        (tmp_path / "broken").touch()
        os.kill(min(program.children()), signal.SIGKILL)
        await until(lambda: program.text.count("ended with code 3, starting it again") >= 3)
        pauses = re.findall(r"again in ([\d.]+) s", program.text)
        assert pauses[:4] == ["0.1", "0.2", "0.4", "0.8"]
        (tmp_path / "broken").unlink()
        await until(lambda: len(program.children()) == 2)
        assert len(await pids(program, tls)) == 2


async def test_a_stop_during_the_start(tmp_path, tls):
    (tmp_path / "hang").touch()
    async with started(tmp_path, tls, wait=False) as program:
        # The first process hangs before it becomes a supervisor.
        await until((tmp_path / "hanging").exists)
        assert program.process.returncode is None
    (tmp_path / "hang").unlink()
    (tmp_path / "hanging").unlink()
    async with started(tmp_path, tls) as program:
        (tmp_path / "hang").touch()
        os.kill(min(program.children()), signal.SIGKILL)
        await until((tmp_path / "hanging").exists)
        # Ctrl+C goes to the whole group, also to the worker that is starting.
        os.killpg(program.process.pid, signal.SIGINT)
        assert await program.process.wait() == 0


async def test_the_port_belongs_to_one_program(tmp_path, tls):
    async with started(tmp_path, tls) as program:
        for workers in (1, 2):
            folder = tmp_path / str(workers)
            folder.mkdir()
            async with started(folder, tls, workers, program.port, wait=False) as second:
                assert await second.process.wait() == 1
                assert f"cannot listen on UDP 127.0.0.1:{program.port}" in second.text


@pytest.mark.parametrize("workers", [0, -1, 65])
async def test_a_wrong_number_of_workers(tmp_path, tls, workers):
    async with started(tmp_path, tls, workers, wait=False) as program:
        assert await program.process.wait() == 1
        assert "workers must be 1 to 64" in program.text


@pytest.mark.parametrize(("code", "exit_code"), [(0, 0), (-15, 0), (-2, 0), (1, 1), (-9, 1)])
def test_which_ends_count_as_clean(code, exit_code):
    """Ctrl+C or SIGTERM can hit a worker before it handles signals."""
    supervisor = Supervisor("", [], [])
    supervisor.stops = 1
    supervisor.lost(None, code)
    assert supervisor.exit_code == exit_code
