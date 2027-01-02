"""What the modules payments and sandbox say and do over a real app: a paid call
that a crash cut off is named in the log, and code of a route runs in the sandbox
with and without a signed-in caller.

VECTOR2_TEST_PAYMENTS=1 says that the modules are installed (tests/fixtures.sh)."""

import asyncio
import importlib.util
import os
import subprocess
import sys

import pytest

if not os.environ.get("VECTOR2_TEST_PAYMENTS"):
    pytest.skip("VECTOR2_TEST_PAYMENTS is not set", allow_module_level=True)


def loaded(folder, name, code, monkeypatch):
    (folder / "app.py").write_text(code, encoding="utf-8")
    spec = importlib.util.spec_from_file_location(name, folder / "app.py")
    module = importlib.util.module_from_spec(spec)
    monkeypatch.setitem(sys.modules, name, module)
    spec.loader.exec_module(module)
    return module.app

PAID = """[server]
http_tcp = true
[modules]
use = ["db", "sqlite", "payments"]
[db]
kind = "sqlite"
name = "pay.db"
[payments]
network = "eip155:84532"
asset = "0x1111111111111111111111111111111111111111"
pay_to = "0x2222222222222222222222222222222222222222"
token_name = "Test"
token_version = "1"
facilitator = "http://127.0.0.1:9"
"""

APP = """from vector2 import App, command, unit
from vector2.payments import paid


@unit
class Shop:
    @paid("0.01")
    @command(path="/make", public=True)
    async def make(self) -> str:
        return "made"


app = App(Shop)
"""

# In a process of its own: two copies of SQLite in one process break each other's locks.
INSERT = """import sqlite3
db = sqlite3.connect("pay.db", timeout=30)
with db:
    for number, state in enumerate(["claimed", "ran", "settling", "settled", "unknown"]):
        db.execute("INSERT INTO v2_payments (id, tenant, person, binding, operation, payer, amount, network, "
                   "asset, mandate, state, status, made) VALUES (?1, 't', 'u', 'b', 'o', 'p', '1', 'n', 'a', ?1, "
                   "?2, 0, strftime('%Y-%m-%dT%H:%M:%S.000000Z', 'now', '-3 hours'))", (f"row{number}", state))
"""


async def test_payments_that_wait_for_a_person_are_named_in_the_log(tmp_path, monkeypatch, serving, caplog):
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    monkeypatch.chdir(tmp_path)
    (tmp_path / "vector.toml").write_text(PAID, encoding="utf-8")
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    for args in (["-m", "vector2", "migrate"], ["-c", INSERT]):
        done = subprocess.run([sys.executable, *args], capture_output=True, text=True, timeout=60)
        assert done.returncode == 0, (done.stdout, done.stderr)

    app = loaded(tmp_path, "paid_app", APP, monkeypatch)
    said = lambda: [one.getMessage() for one in caplog.records if "wait for a person" in one.getMessage()]
    async with serving(app):
        for _ in range(100):
            if said():
                break
            await asyncio.sleep(0.05)
    assert len(said()) == 1, caplog.text
    text = said()[0]
    for row in ["row0 (claimed, 3 h)", "row1 (ran, 3 h)", "row2 (settling, 3 h)", "row4 (unknown, 3 h)"]:
        assert row in text, text
    assert "row3" not in text, text  # settled: nobody has to look


BOXED = """[server]
http_tcp = true
[modules]
use = ["sandbox"]
[sandbox]
runs = 2
"""


CALC = """from vector2 import App, Caller, Inject, command, unit
from vector2.sandbox import Sandbox


@unit
class Calc:
    @command
    async def mine(self, box: Inject[Sandbox]) -> str:
        return (await box.run("print(6 * 7)")).stdout.decode()

    @command(public=True)
    async def open(self, box: Inject[Sandbox]) -> str:
        return (await box.run("print(6 * 7)")).stdout.decode()


app = App(Calc, tokens={"a": Caller("acme", "ann")})
"""


async def test_a_route_runs_code_in_the_sandbox_with_and_without_a_caller(tmp_path, monkeypatch, serving):
    pytest.importorskip("vector2.sandbox")
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    monkeypatch.chdir(tmp_path)
    (tmp_path / "vector.toml").write_text(BOXED, encoding="utf-8")
    app = loaded(tmp_path, "calc_app", CALC, monkeypatch)
    async with serving(app) as (client, _):
        mine = await client.call("POST", "/calc/mine", headers=client.bearer("a"))
        assert (mine.status, mine.json) == (200, "42\n"), mine.text
        anyone = await client.call("POST", "/calc/open")
        assert (anyone.status, anyone.json) == (200, "42\n"), anyone.text
