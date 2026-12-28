"""The shared cache and the broker `redis` against a server that speaks only TLS and
asks for a password.

Needs VECTOR2_TEST_REDIS_TLS ("localhost:port"), VECTOR2_TEST_REDIS_TLS_DIR (a folder with
`ca.pem` of that server, `other.pem` of nobody and the file `password`), VECTOR2_TEST_DB and
VECTOR2_TEST_DB_CONFIG (PostgreSQL)."""

import contextlib
import json
import os
import shutil
import socket
import ssl
import subprocess
import sys
import time
import uuid
from pathlib import Path

import pytest

from conftest import Client, own_database

SERVER, FILES = os.environ.get("VECTOR2_TEST_REDIS_TLS"), Path(os.environ.get("VECTOR2_TEST_REDIS_TLS_DIR", "."))
ADDRESS, LINES = own_database("v2_redis_tls_test") if SERVER else (None, None)
if not SERVER or not ADDRESS:
    pytest.skip("VECTOR2_TEST_REDIS_TLS or VECTOR2_TEST_DB is not set", allow_module_level=True)
PASSWORD = (FILES / "password").read_text(encoding="utf-8").strip()

APP = '''
from dataclasses import dataclass

from vector2 import App, Caller, Send, command, event, query, service, unit
from vector2.db import Model, add, cached, db, find, key
from vector2.events import listen


class Entry(Model, tenant=True, table="tls_entry"):
    id: int = key()
    tenant_id: str
    text: str


@event(durable=True)
@dataclass
class Paid:
    order: int


@service
class Listening:
    @db
    def keep(self, text: str) -> None:
        add(Entry(text=text))

    @listen
    async def paid(self, paid: Paid) -> None:
        await self.keep(f"paid {paid.order}")


@unit(path="/entries")
class Entries:
    paid: Send[Paid]

    @cached(seconds=600)
    @db
    def rows(self) -> list[Entry]:
        return find(Entry, order=Entry.id)

    @db
    def put(self, text: str) -> None:
        add(Entry(text=text))

    @query(path="/")
    async def every(self, caller: Caller) -> list[Entry]:
        return await self.rows()

    @command(path="/put/{text}")
    async def make(self, text: str, caller: Caller) -> None:
        await self.put(text)

    @command(path="/pay/{order}")
    async def pay(self, order: int, caller: Caller) -> None:
        await self.paid(Paid(order))


app = App(Entries, Listening, tokens={"ann": Caller("acme", "ann")})
'''


def ask(*words: str | bytes):
    """One command to the server over TLS, in its own protocol."""
    trust = ssl.create_default_context(cafile=str(FILES / "ca.pem"))
    host, port = SERVER.rsplit(":", 1)
    with socket.create_connection((host, int(port)), 5) as plain, trust.wrap_socket(plain, server_hostname=host) as link:
        lines = link.makefile("rb")

        def read():
            line = lines.readline().rstrip(b"\r\n")
            kind, rest = line[:1], line[1:]
            assert kind != b"-", rest
            if kind == b"$":
                return None if rest == b"-1" else lines.read(int(rest) + 2)[:-2]
            if kind == b"*":
                return [read() for _ in range(int(rest))]
            return int(rest) if kind == b":" else rest

        for command in (("AUTH", PASSWORD), words):
            parts = [word if isinstance(word, bytes) else word.encode() for word in command]
            link.sendall(b"*%d\r\n" % len(parts) + b"".join(b"$%d\r\n%s\r\n" % (len(one), one) for one in parts))
            answer = read()
        return answer


def soon(check, log):
    until = time.monotonic() + 20
    while not (found := check()):
        assert time.monotonic() < until, log()
        time.sleep(0.1)
    return found


class Running:
    """One server process of the app, with its secrets in the vault."""

    def __init__(self, folder: Path, sections: str, modules: str, secret: str):
        folder.mkdir()
        self.folder, self.name = folder, "server.log"
        shutil.copy(FILES / "ca.pem", folder)
        shutil.copy(FILES / "other.pem", folder)
        config = f'[server]\nhttp_tcp = true\n[modules]\nuse = [{modules}]\n[db]\n{LINES}\n{sections}'
        (folder / "vector.toml").write_text(config, encoding="utf-8")
        (folder / "app.py").write_text(APP, encoding="utf-8")
        for words, text in ((["secrets", "init"], None), (["secrets", "set", secret], PASSWORD), (["migrate"], None)):
            flavor = ["--flavor", "dev"] if words[0] == "secrets" else []
            done = subprocess.run([sys.executable, "-m", "vector2", *words, *flavor], cwd=folder, input=text,
                                  capture_output=True, text=True, timeout=60)
            assert done.returncode == 0, done.stdout + done.stderr

    def again(self) -> "Running":
        """A second process of the same app, as on another machine."""
        other = object.__new__(Running)
        other.folder, other.name = self.folder, "second.log"
        return other

    def __enter__(self):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        command = [sys.executable, "-m", "vector2", "run", "app.py", "--flavor", "dev", "--port", str(port)]
        with (self.folder / self.name).open("w") as out:
            self.process = subprocess.Popen(command, cwd=self.folder, stdout=out, stderr=subprocess.STDOUT)
        self.client = Client(port)

        def up():
            assert self.process.poll() is None, self.log()
            with contextlib.suppress(OSError), socket.create_connection(("127.0.0.1", port), 1):
                return True

        soon(up, self.log)
        return self

    def __exit__(self, *fault):
        self.process.terminate()
        self.process.wait(timeout=30)

    def log(self) -> str:
        return (self.folder / self.name).read_text()

    def texts(self) -> list[str]:
        reply = self.client.send("GET", "/entries", headers=self.client.bearer("ann"))
        assert reply.status == 200, reply.text + self.log()
        return [row["text"] for row in reply.json]

    def post(self, path: str) -> None:
        reply = self.client.send("POST", f"/entries{path}", headers=self.client.bearer("ann"))
        assert reply.status < 300, reply.text + self.log()


@pytest.fixture(autouse=True)
def empty():
    text = "drop schema public cascade; create schema public"
    subprocess.run(["psql", ADDRESS, "-v", "ON_ERROR_STOP=1", "-qc", text], check=True, capture_output=True)


def cache(prefix: str, ca: str = "ca.pem") -> str:
    return f'[cache]\nkind = "redis"\nurl = "rediss://{SERVER}"\nprefix = "{prefix}"\nca_file = "{ca}"\ntimeout = 1\ncheck = 0\n'


def test_the_cache_works_over_tls_with_a_password(tmp_path):
    prefix = f"t{uuid.uuid4().hex[:12]}"
    modules = '"db", "postgres", "events"'
    with Running(tmp_path / "one", cache(prefix), modules, "cache.password") as one, one.again() as two:
        assert one.texts() == []
        soon(lambda: ask("KEYS", f"{prefix}*"), one.log)
        assert two.texts() == []
        one.post("/put/first")
        # The other process hears of the write through the server.
        assert two.texts() == ["first"]
        assert "cannot be reached" not in one.log() + two.log()


def test_a_server_of_another_authority_is_not_trusted(tmp_path):
    prefix = f"t{uuid.uuid4().hex[:12]}"
    modules = '"db", "postgres", "events"'
    with Running(tmp_path / "one", cache(prefix, "other.pem"), modules, "cache.password") as one:
        # The app goes on without the shared cache, and says why.
        one.post("/put/first")
        assert one.texts() == ["first"]
        soon(lambda: "cannot be reached" in one.log(), one.log)
        assert ask("KEYS", f"{prefix}*") == []
        assert PASSWORD not in one.log()


def broker(out: str, into: str, ca: str = "ca.pem") -> str:
    return (f'[events]\nforward = ["redis/out"]\n[redis]\nservers = ["{SERVER}"]\nuser = "default"\nca_file = "{ca}"\n'
            f'send = "{out}"\nreceive = ["{into}"]\naccept = ["Paid"]\ntenants = ["{into}=acme"]\n')


def test_events_go_out_and_come_in_over_tls(tmp_path):
    out, into = (f"{way}{uuid.uuid4().hex[:12]}" for way in ("out", "in"))
    modules = '"db", "postgres", "events", "redis"'
    with Running(tmp_path / "one", broker(out, into), modules, "redis.password") as one:
        one.post("/pay/7")
        [[_, fields]] = soon(lambda: ask("XRANGE", out, "-", "+"), one.log)
        sent = dict(zip(fields[::2], fields[1::2]))
        body = next(json.loads(value) for value in sent.values() if value.startswith(b"{"))
        assert (body["type"], body["data"]) == ("Paid", {"order": 7}), body
        name = next(key for key, value in sent.items() if value.startswith(b"{"))
        # The same form from another system: new id and source.
        body |= {"id": uuid.uuid4().hex, "source": "/billing", "data": {"order": 8}}
        ask("XADD", into, "*", name, json.dumps(body), "content-type", "application/cloudevents+json")

        def both():
            one.post(f"/put/{uuid.uuid4().hex}")  # a write of this process, so the read is not an old one
            return {"paid 7", "paid 8"} <= set(one.texts())

        soon(both, one.log)
        assert PASSWORD not in one.log()


def test_the_broker_does_not_trust_another_authority(tmp_path):
    out, into = (f"{way}{uuid.uuid4().hex[:12]}" for way in ("out", "in"))
    modules = '"db", "postgres", "events", "redis"'
    with Running(tmp_path / "one", broker(out, into, "other.pem"), modules, "redis.password") as one:
        one.post("/pay/7")  # stored, and sent when the broker can be reached
        soon(lambda: "does not answer" in one.log(), one.log)
        assert ask("EXISTS", out) == 0
