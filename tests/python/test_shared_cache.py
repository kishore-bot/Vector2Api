"""`[cache]`: one cache for two server processes, through Redis or Valkey.

Needs VECTOR2_TEST_VALKEY ("host:port" of a server that may be emptied and
paused), VECTOR2_TEST_DB and VECTOR2_TEST_DB_CONFIG (PostgreSQL)."""

import asyncio
import contextlib
import os
import socket
import subprocess
import sys
import time
import uuid

import pytest

from conftest import Client, own_database

SERVER = os.environ.get("VECTOR2_TEST_VALKEY")
ADDRESS, LINES = own_database("v2_shared_cache_test") if SERVER else (None, None)
if not SERVER or not ADDRESS:
    pytest.skip("VECTOR2_TEST_VALKEY or VECTOR2_TEST_DB is not set", allow_module_level=True)

APP = '''
from dataclasses import dataclass

from vector2 import App, Caller, command, query, unit
from vector2.db import Model, add, cached, change, db, find, key


class Entry(Model, tenant=True, table="shc_entry"):
    id: int = key()
    tenant_id: str
    text: str


@dataclass
class EntryOut:
    id: int
    text: str


@unit(path="/entries")
class Entries:
    @cached(seconds=600)
    @db
    def rows(self) -> list[EntryOut]:
        return find(Entry, order=Entry.id)

    @db
    def put(self, text: str) -> None:
        add(Entry(text=text))

    @db
    def rename(self, text: str) -> None:
        change(Entry, where=[Entry.text != ""], text=text)

    @query(path="/")
    async def every(self, caller: Caller) -> list[EntryOut]:
        return await self.rows()

    @command(path="/put/{text}")
    async def make(self, text: str, caller: Caller) -> None:
        await self.put(text)

    @command(path="/rename/{text}")
    async def renamed(self, text: str, caller: Caller) -> None:
        await self.rename(text)


app = App(Entries, tokens={"ann": Caller("acme", "ann"), "zed": Caller("other", "zed")})
'''


def say(*words: str) -> None:
    """One command to the server, in its own protocol."""
    host, port = SERVER.rsplit(":", 1)
    text = f"*{len(words)}\r\n" + "".join(f"${len(w.encode())}\r\n{w}\r\n" for w in words)
    with socket.create_connection((host, int(port)), 5) as sock:
        sock.sendall(text.encode())
        assert not sock.recv(100).startswith(b"-")


def sql(text: str) -> None:
    """A write that the app does not see."""
    subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qc", text], check=True, capture_output=True)


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


class Pair:
    def __init__(self, folder, server: str, check: str = "1") -> None:
        self.folder = folder
        self.prefix = f"t{uuid.uuid4().hex[:12]}"
        config = (
            '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "postgres"]\n'
            f'[db]\n{LINES}\n[cache]\nkind = "redis"\nurl = "redis://{server}"\n'
            f'prefix = "{self.prefix}"\ncheck = {check}\n'
        )
        (folder / "vector.toml").write_text(config, encoding="utf-8")
        (folder / "app.py").write_text(APP, encoding="utf-8")
        sql("drop table if exists shc_entry")
        subprocess.run([sys.executable, "-m", "vector2", "migrate"], cwd=folder, check=True, capture_output=True)
        self.processes: list[subprocess.Popen] = []
        self.clients: list[Client] = []

    def start(self) -> None:
        for number in range(2):
            port = free_port()
            command = [sys.executable, "-m", "vector2", "run", "app.py", "--flavor", "dev", "--port", str(port)]
            log = (self.folder / f"{number}.log").open("w")
            self.processes.append(subprocess.Popen(command, cwd=self.folder, stdout=log, stderr=subprocess.STDOUT))
            self.clients.append(Client(port))
        for number, client in enumerate(self.clients):
            until = time.monotonic() + 30
            while True:
                assert self.processes[number].poll() is None, self.log(number)
                with contextlib.suppress(OSError), socket.create_connection(("127.0.0.1", client.port), 1):
                    break
                assert time.monotonic() < until, self.log(number)
                time.sleep(0.05)

    def log(self, number: int) -> str:
        return (self.folder / f"{number}.log").read_text()

    def read(self, at: int, who: str = "ann") -> list[str]:
        client = self.clients[at]
        reply = client.send("GET", "/entries/", headers=client.bearer(who))
        assert reply.status == 200, reply.text + self.log(at)
        return [row["text"] for row in reply.json]

    def post(self, at: int, path: str, who: str = "ann") -> None:
        client = self.clients[at]
        reply = client.send("POST", path, headers=client.bearer(who))
        assert reply.status < 300, reply.text + self.log(at)

    def seen_after(self, at: int, wanted: list[str], most: float) -> float:
        """How long until `at` gives `wanted`; fails after `most` seconds."""
        began = time.monotonic()
        while (found := self.read(at)) != wanted:
            assert time.monotonic() - began < most, f"{found} is not {wanted} after {most} s\n{self.log(at)}"
            time.sleep(0.02)
        return time.monotonic() - began

    def stop(self) -> None:
        for process in self.processes:
            process.kill()
            process.wait(10)


@pytest.fixture
def pairs(tmp_path):
    made: list[Pair] = []

    def make(server: str = SERVER, check: str = "1") -> Pair:
        pair = Pair(tmp_path, server, check)
        made.append(pair)
        pair.start()
        return pair

    yield make
    for pair in made:
        pair.stop()


def test_one_process_answers_from_what_the_other_read(pairs) -> None:
    pair = pairs()
    pair.post(0, "/entries/put/one")
    pair.post(0, "/entries/put/theirs", "zed")
    assert pair.read(0) == ["one"]
    time.sleep(0.2)
    sql("update shc_entry set text = 'behind' where tenant_id = 'acme'")
    # The second process never read it: only the server has the old answer.
    assert pair.read(1) == ["one"]
    # Another tenant never gets it, from either.
    assert pair.read(1, "zed") == ["theirs"]
    assert pair.read(0, "zed") == ["theirs"]


@pytest.mark.parametrize("check", ["1", "60"])
def test_a_write_of_one_process_clears_the_other(pairs, check: str) -> None:
    pair = pairs(check=check)
    pair.post(0, "/entries/put/one")
    assert pair.read(0) == pair.read(1) == ["one"]
    assert pair.read(1) == ["one"]
    pair.post(0, "/entries/rename/two")
    assert pair.read(0) == ["two"]
    # With check = 60 only the message of the server can be this fast.
    took = pair.seen_after(1, ["two"], 1.5)
    print(f"check = {check}: the other process showed the write after {took * 1000:.1f} ms")
    pair.post(1, "/entries/rename/three")
    assert pair.read(1) == ["three"]
    pair.seen_after(0, ["three"], 1.5)


def test_an_emptied_server_gives_nothing_old(pairs) -> None:
    pair = pairs()
    pair.post(0, "/entries/put/one")
    assert pair.read(0) == ["one"]
    time.sleep(0.2)
    sql("update shc_entry set text = 'behind'")
    say("FLUSHALL")
    assert pair.read(1) == ["behind"]
    # The first one had it in memory; its tables have new tokens now.
    pair.seen_after(0, ["behind"], 1.5)


def test_a_slow_server_holds_nothing_up_and_comes_back(pairs) -> None:
    pair = pairs()
    pair.post(0, "/entries/put/one")
    assert pair.read(0) == pair.read(1) == ["one"]
    say("CLIENT", "PAUSE", "4000", "ALL")
    began = time.monotonic()
    pair.post(0, "/entries/rename/two")
    took = time.monotonic() - began
    print(f"a write with the server paused: {took * 1000:.0f} ms")
    assert took < 1.0
    assert pair.read(0) == ["two"]
    # Nobody can be told: the other process is at most `check` behind.
    assert pair.seen_after(1, ["two"], 2.0) < 2.0
    slowest = 0.0
    while time.monotonic() - began < 4.5:
        one = time.monotonic()
        assert pair.read(0) == ["two"] and pair.read(1) == ["two"]
        slowest = max(slowest, time.monotonic() - one)
        time.sleep(0.1)
    print(f"the slowest pair of reads with the server paused: {slowest * 1000:.0f} ms")
    assert slowest < 0.5
    # Back: what was owed is sent, and answers are shared again.
    time.sleep(1.5)
    assert pair.read(0) == ["two"]
    time.sleep(0.2)
    sql("update shc_entry set text = 'behind'")
    assert pair.read(1) in (["two"], ["behind"])
    for number in range(2):
        assert pair.log(number).count("going on without it") == 1, pair.log(number)
        assert "answers again" in pair.log(number), pair.log(number)


def test_without_a_server_the_app_works_and_says_it_once(pairs) -> None:
    pair = pairs(server=f"127.0.0.1:{free_port()}")
    pair.post(0, "/entries/put/one")
    for _ in range(20):
        assert pair.read(0) == pair.read(1) == ["one"]
    pair.post(0, "/entries/rename/two")
    assert pair.read(0) == ["two"]
    pair.seen_after(1, ["two"], 2.0)
    assert pair.log(1).count("going on without it") == 1, pair.log(1)
