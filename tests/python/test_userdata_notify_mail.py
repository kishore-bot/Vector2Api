"""The way "mail" of `notify` and the erase of a person, over a real app on SQLite
with an SMTP server on this computer: the job of a mail names no address and no
text, a mail that waits is not sent after its person is erased, and a job that an
earlier release put with the address in it is still handled.

VECTOR2_TEST_NOTIFY=1 says that the modules are installed (tests/fixtures.sh)."""

import asyncio
import base64
import email
import json
import os
import socketserver
import subprocess
import sys
import threading
import uuid

import pytest

from vector2 import App, Caller, Inject, _loop, command, query, unit

if not os.environ.get("VECTOR2_TEST_NOTIFY"):
    pytest.skip("VECTOR2_TEST_NOTIFY is not set", allow_module_level=True)

from vector2.notify import Notifier  # noqa: E402

# Importing `userdata` makes every later app of the process need that module, so
# its start hook is taken back here and lent to the test of this file. Another
# file may have imported it first.
_before = list(_loop.on_open)
from vector2.userdata import Userdata, _databases  # noqa: E402

for _hook in [hook for hook in _loop.on_open if hook not in _before]:
    _loop.on_open.remove(_hook)

# The longest text of a notification.
LONG = "x" * 8192


class Relay(socketserver.BaseRequestHandler):
    # Set: mails are taken. Clear: "try later", so their jobs wait.
    up = threading.Event()
    got: list = []

    def handle(self):
        lines = self.request.makefile("rb")

        def say(text):
            self.request.sendall(text.encode() + b"\r\n")

        if not self.up.is_set():
            return say("421 later")
        say("220 relay")
        to, data = "", []
        while line := lines.readline().decode().rstrip("\r\n"):
            verb = line[:4].upper()
            if verb == "RCPT":
                to = line.split("<")[1].split(">")[0]
            if verb == "DATA":
                say("354 go on")
                while (one := lines.readline().decode().rstrip("\r\n")) != ".":
                    data.append(one)
                self.got.append((to, "\n".join(data)))
            if verb == "QUIT":
                return say("221 bye")
            say("250 ok")


@unit(path="/")
class Shop:
    notifier: Notifier

    @command(path="/tell/{user}/{key}", public=True)
    async def tell(self, user: str, key: str) -> str:
        text = LONG if key == "long" else f"words-for-{user}-{key}"
        done = await self.notifier.send(user, "order", f"title-{key}", text, key=key, tenant="one",
                                        address=f"{user}@{key}.example")
        return done.state


@unit(path="/person")
class Me:
    @query(path="/export/{user}")
    async def export(self, user: str, data: Inject[Userdata]) -> list[str]:
        rows, after = [], None
        while True:
            block = await data.export(user, after=after)
            rows += [f"{table.table} {row}" for table in block.tables for row in table.rows]
            if (after := block.next) is None:
                return rows

    @command(path="/erase/{user}")
    async def erase(self, user: str, data: Inject[Userdata]) -> str:
        plan = await data.plan(user)
        return await data.erase(user, plan.digest)

    @query(path="/status/{request}")
    async def status(self, request: str, data: Inject[Userdata]) -> str:
        return (await data.status(request)).state


class _Job:
    def __init__(self):
        self.left, self.answers = [("db.command/1", "", ["migrate"])], []

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        self.answers.append((code, text))


# In a process of its own: two copies of SQLite in one process, the one of Python
# and the one of the app, break the locks of each other.
_RUN = """
import json, sqlite3, sys
db = sqlite3.connect(sys.argv[1], timeout=30)
with db:
    print(json.dumps(db.execute(sys.argv[2], json.loads(sys.argv[3])).fetchall()))
"""


def _rows(file, text, *values):
    done = subprocess.run([sys.executable, "-c", _RUN, file, text, json.dumps(values)],
                          capture_output=True, text=True, check=True)
    return [tuple(row) for row in json.loads(done.stdout)]


async def _until(found, seconds=60):
    async with asyncio.timeout(seconds):
        while not found():
            await asyncio.sleep(0.05)


def _mail_jobs(file):
    """The inputs of the mail jobs; bytes are stored as base64."""
    found = _rows(file, "select input, is_binary from v2_jobs where name = 'notify/mail'")
    return [base64.b64decode(text).decode() if binary else text for text, binary in found]


def _as_an_earlier_release(file, user, key):
    """The job of this mail as it was put before: all of the mail in its input,
    and no row of a delivery."""
    notice = _rows(file, "select id from v2_notify_notices where user_id = ? and dedupe = ?", user, key)[0][0]
    (row,) = _rows(file, "select id from v2_notify_deliveries where notice = ?", notice)
    old = json.dumps([f"{user}@{key}.example", f"title-{key}", f"words-for-{user}-{key}", notice])
    new, old = (base64.b64encode(one).decode() for one in (row[0].encode(), old.encode()))
    _rows(file, "update v2_jobs set input = ? where name = 'notify/mail' and input = ? and is_binary", old, new)
    _rows(file, "delete from v2_notify_deliveries where id = ?", row[0])


async def test_a_mail_is_erased_with_its_person(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(_loop, "on_open", [*_loop.on_open, _databases])
    Relay.up.clear()
    Relay.got.clear()
    relay = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Relay)
    relay.daemon_threads = True
    threading.Thread(target=relay.serve_forever, daemon=True).start()
    file = str(tmp_path / "mail_test.db")
    config = (f'[server]\nhttp_tcp = true\n[db]\nkind = "sqlite"\nname = "{file}"\n'
              f'[modules]\nuse = ["db", "sqlite", "jobs", "mail", "notify", "userdata"]\n'
              f'[jobs]\npoll = "100ms"\nretry_base = "3s"\nretry_max = "3s"\n'
              f'[mail]\nhost = "127.0.0.1"\nport = {relay.server_address[1]}\ntls = "none"\n'
              f'sender = "shop@example.com"\n[notify]\nways = ["mail"]\n')

    def app():
        return App(Shop, Me, config=config, tokens={"ana": Caller("one", "ana", ("userdata:others",))})

    job = _Job()
    await _loop._command(app(), job, str(tmp_path), "dev")
    assert job.answers[0][0] == 0, job.answers
    try:
        async with serving(app()) as (client, _):
            headers = client.bearer("ana")
            for user, key in [("cat", "new"), ("cat", "old"), ("dog", "new"), ("dog", "long"), ("eve", "old")]:
                reply = await client.call("POST", f"/tell/{user}/{key}")
                assert reply.json == "sent", reply.text
            # No job names a receiver or a text.
            inputs = " ".join(_mail_jobs(file))
            assert len(_mail_jobs(file)) == 5 and "example" not in inputs and "words" not in inputs, inputs
            # SMS and push of the person, and one of the same user of another tenant.
            for tenant, way in [("one", "sms"), ("one", "push"), ("two", "sms")]:
                _rows(file, "insert into v2_notify_deliveries (id, user_id, notice, way, receiver, title, body, state, "
                            "reason, tenant) values (?, 'cat', ?, ?, ?, '', 'text', 'sent', '', ?)",
                      str(uuid.uuid4()), str(uuid.uuid4()), way, f"{way}-of-{tenant}", tenant)
            exported = "\n".join((await client.call("GET", "/person/export/cat", headers=headers)).json)
            assert "sms-of-one" in exported and "push-of-one" in exported and "-of-two" not in exported, exported
            assert "cat@new.example" in exported and "words-for-cat-new" in exported, exported
            assert "dog@" not in exported, exported
            _as_an_earlier_release(file, "cat", "old")
            _as_an_earlier_release(file, "eve", "old")

            started = await client.call("POST", "/person/erase/cat", headers=headers)
            assert started.status == 200, started.text
            for _ in range(100):
                state = (await client.call("GET", f"/person/status/{started.json}", headers=headers)).json
                if state == "done":
                    break
                await asyncio.sleep(0.1)
            assert state == "done", state
            assert Relay.got == []
            left = "select receiver from v2_notify_deliveries where user_id = 'cat'"
            assert _rows(file, left) == [("sms-of-two",)]

            Relay.up.set()
            unfinished = "select count(*) from v2_jobs where name = 'notify/mail' and state < 3"
            await _until(lambda: _rows(file, unfinished) == [(0,)])
            assert sorted(to for to, _ in Relay.got) == ["dog@long.example", "dog@new.example", "eve@old.example"]
            assert all("cat" not in data for _, data in Relay.got)
            long = email.message_from_string(dict(Relay.got)["dog@long.example"])
            assert long.get_payload(decode=True).decode().strip() == LONG
            # A mail that has ended holds no address and no text any more.
            held = "select state, receiver, title, body from v2_notify_deliveries where user_id = 'dog'"
            assert _rows(file, held) == [("sent", "", "", "")] * 2

            # Old rows go with the next message, also in an app that only mails.
            _rows(file, "update v2_notify_deliveries set made = '2000-01-01T00:00:00.000000Z' where user_id = 'dog'")
            assert (await client.call("POST", "/tell/dog/again")).json == "sent"
            count = "select count(*) from v2_notify_deliveries where user_id = 'dog'"
            assert _rows(file, count) == [(1,)]
    finally:
        relay.shutdown()
        relay.server_close()
