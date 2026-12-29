"""`[limits] rates = "redis"`: two server processes started on their own, as on
two machines, count one allowance. Needs VECTOR2_TEST_VALKEY."""

import contextlib
import os
import socket
import subprocess
import sys
import time
import uuid

import pytest

from conftest import Client

SERVER = os.environ.get("VECTOR2_TEST_VALKEY")
if not SERVER:
    pytest.skip("VECTOR2_TEST_VALKEY is not set", allow_module_level=True)

APP = '''
from vector2 import App, Rate, query, unit


@unit(path="/limited")
class Limited:
    @query(path="/few", public=True, rate=Rate(5, per="minute"))
    async def few(self) -> int:
        return 1

    @query(path="/many", public=True, rate=Rate(200, per="minute"))
    async def many(self) -> int:
        return 1


app = App(Limited)
'''


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


@pytest.fixture
def machines(tmp_path):
    processes: list[subprocess.Popen] = []

    def start(server: str = SERVER, shared: bool = True) -> list[Client]:
        config = (
            '[server]\nhttp_tcp = true\n'
            + ('[limits]\nrates = "redis"\n' if shared else "")
            + (f'[cache]\nkind = "redis"\nurl = "redis://{server}"\nprefix = "t{uuid.uuid4().hex[:12]}"\n' if shared else "")
        )
        (tmp_path / "vector.toml").write_text(config, encoding="utf-8")
        (tmp_path / "app.py").write_text(APP, encoding="utf-8")
        clients = []
        for number in range(2):
            port = free_port()
            command = [sys.executable, "-m", "vector2", "run", "app.py", "--flavor", "dev", "--port", str(port)]
            log = (tmp_path / f"{number}.log").open("w")
            processes.append(subprocess.Popen(command, cwd=tmp_path, stdout=log, stderr=subprocess.STDOUT))
            clients.append(Client(port))
            until = time.monotonic() + 30
            while True:
                assert processes[-1].poll() is None, (tmp_path / f"{number}.log").read_text()
                with contextlib.suppress(OSError), socket.create_connection(("127.0.0.1", port), 1):
                    break
                assert time.monotonic() < until
                time.sleep(0.05)
        return clients

    yield start
    for process in processes:
        process.kill()
        process.wait(10)


def statuses(clients: list[Client], path: str, requests: int) -> list[int]:
    return [clients[at % 2].send("GET", path).status for at in range(requests)]


@pytest.mark.parametrize("path,limit", [("/limited/few", 5), ("/limited/many", 200)])
def test_two_machines_count_one_allowance(machines, path: str, limit: int) -> None:
    clients = machines()
    found = statuses(clients, path, limit + 40)
    assert found.count(200) == limit, found
    assert found[-20:] == [429] * 20
    refused = clients[0].send("GET", path)
    assert 0 < int(refused.headers["retry-after"]) <= 60


def test_without_the_setting_each_counts_for_itself(machines) -> None:
    clients = machines(shared=False)
    assert statuses(clients, "/limited/few", 20).count(200) == 10


def test_without_a_server_each_machine_counts_and_says_it_once(machines, tmp_path) -> None:
    clients = machines(server=f"127.0.0.1:{free_port()}")
    assert statuses(clients, "/limited/few", 20).count(200) == 10
    assert (tmp_path / "0.log").read_text().count("going on without it") == 1
