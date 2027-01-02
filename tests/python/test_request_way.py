"""The way of one request in dev: `vector2 call --json` says each check that it passed
and what refused it. Nobody else gets it, and the answer is the same without it."""

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest
from test_dev_reload import dev

APP = '''
from dataclasses import dataclass
from typing import Annotated
from vector2 import App, Call, Caller, command, guard, query, unit
from vector2.errors import NotFound
from vector2.fields import Range

@dataclass
class Order:
    amount: Annotated[int, Range(min=1)]

@guard
class OnlySmall:
    async def allow(self, call: Call) -> bool:
        return call.caller is not None and call.caller.user_id != "bob"

@unit
class Orders:
    @query(public=True)
    def open(self) -> int:
        return 1

    @query(allow="orders.read")
    def get(self, id: int) -> int:
        if id == 404:
            raise NotFound("no such order")
        return id

    @command(allow="orders.write")
    def add(self, new: Order) -> int:
        return new.amount

@unit(guards=(OnlySmall,))
class Guarded:
    @query(allow="orders.read")
    async def get(self) -> int:
        return 7

ALL = ("orders.read", "orders.write")
app = App(Orders, Guarded, tokens={"ann": Caller("shop", "ann", ALL), "bob": Caller("shop", "bob", ALL),
                                   "eve": Caller("shop", "eve", ())})
'''


@pytest.fixture
def project(tmp_path: Path) -> Path:
    (tmp_path / "app.py").write_text(APP)
    (tmp_path / "vector.toml").write_text("[server]\nhttp_tcp = true\n")
    return tmp_path


def call(folder: Path, *words: str, token: str = "", body: str = "", json_: bool = True):
    env = {**os.environ, "VECTOR_TOKEN": token}
    done = subprocess.run([sys.executable, "-m", "vector2", "call", *words, *(["--json"] if json_ else [])], cwd=folder,
                          env=env, input=body, capture_output=True, text=True, timeout=60)
    assert done.returncode == 0, done.stdout + done.stderr
    return json.loads(done.stdout.splitlines()[-1]) if json_ else done.stdout


def steps(answer) -> list[tuple[str, bool]]:
    return [(one["step"], one["ok"]) for one in answer["way"]]


BEFORE = [("route", True), ("login", True)]


def test_each_way_ends_where_the_request_ended(project):
    with dev(project) as running:
        def ask(*words, **more):
            return call(project, *words, "--url", running.url, **more)

        good = ask("GET", "/orders/open")
        assert good["status"] == 200 and steps(good) == [*BEFORE, ("input", True), ("handler", True)], good
        assert good["way"][1]["said"] == "not needed, the route is public"
        # It stands beside the answer, not in it.
        assert not [one for one in good["headers"] if "way" in one["name"]]

        lost = ask("GET", "/nowhere")
        assert lost["status"] == 404 and steps(lost) == [("route", False)], lost
        nobody = ask("GET", "/orders/get?id=1")
        assert nobody["status"] == 401 and steps(nobody) == [("route", True), ("login", False)], nobody
        eve = ask("GET", "/orders/get?id=1", token="eve")
        assert eve["status"] == 403 and steps(eve) == [*BEFORE, ("permission", False)], eve
        assert eve["way"][-1]["said"] == "orders.read is missing"
        wrong = ask("GET", "/orders/get?id=x", token="ann")
        assert wrong["status"] in (400, 422) and steps(wrong) == [*BEFORE, ("permission", True), ("input", False)], wrong
        body = ask("POST", "/orders/add", token="ann", body='{"amount": 0}')
        assert body["status"] in (400, 422) and steps(body) == [*BEFORE, ("permission", True), ("input", False)], body
        raised = ask("GET", "/orders/get?id=404", token="ann")
        assert raised["status"] == 404 and steps(raised)[-1] == ("handler", False), raised
        assert "no such order" in raised["way"][-1]["said"] and raised["way"][2]["said"] == "orders.read"

        ann, bob = ask("GET", "/guarded/get", token="ann"), ask("GET", "/guarded/get", token="bob")
        assert steps(ann)[-2:] == [("guard", True), ("handler", True)], ann
        assert bob["status"] == 403 and steps(bob)[-1] == ("guard", False), bob
        assert "ann" not in json.dumps(bob) and "VECTOR" not in json.dumps(bob)


def test_the_words_for_a_person(project):
    said = call(project, "GET", "/orders/get?id=1", token="eve", json_=False)
    assert "  route      ok" in said and "  permission REFUSED" in said, said
