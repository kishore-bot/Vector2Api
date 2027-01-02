"""Every line in the log that a request writes carries its id, and `[server] log`
says how a line looks while the app configures no logging."""

import asyncio
import json
import logging
import os
import subprocess
import sys
from collections.abc import AsyncIterator

import pytest

from test_session import open_socket
from vector2 import App, Session, command, on_error, on_success, query, service, session, stream, unit
from vector2.errors import Conflict

log = logging.getLogger("shop")
CONFIG = "[server]\nhttp_tcp = true\n"
TRACE = "4bf92f3577b34da6a3ce929d0e0e4736"
PARENT = {"traceparent": f"00-{TRACE}-00f067aa0ba902b7-01"}
GATE: dict = {}


@unit(path="/a")
class Api:
    @query(path="/quiet", public=True)
    async def quiet(self) -> int:
        return 1

    @query(path="/plain/{item}", public=True)
    def plain(self, item: str) -> int:
        log.warning("plain %s", item)
        return 1

    @query(path="/wait/{item}", public=True)
    async def wait(self, item: str) -> int:
        log.warning("before %s", item)
        GATE.setdefault("in", []).append(item)
        while len(GATE["in"]) < 2:
            await asyncio.sleep(0.01)
        log.warning("after %s", item)
        await asyncio.to_thread(log.warning, "thread %s", item)
        await asyncio.gather(self._child(item))
        return 1

    async def _child(self, item):
        log.warning("child %s", item)

    @query(path="/broken", public=True)
    async def broken(self) -> int:
        await asyncio.sleep(0.01)
        raise KeyError("lost")

    @command(path="/taken", public=True)
    async def taken(self) -> int:
        raise Conflict("taken")

    @command(path="/add", public=True)
    async def add(self) -> int:
        log.warning("adding")
        return 1

    @on_error(Conflict)
    async def said(self, error: Conflict) -> Conflict:
        log.warning("caught")
        return error

    @on_success(add)
    async def told(self, answer: int) -> None:
        log.warning("followed")

    @stream(path="/flow", public=True)
    async def flow(self) -> AsyncIterator[int]:
        log.warning("streaming")
        yield 1

    @session(path="/talk", public=True)
    async def talk(self, chat: Session[str, str]) -> None:
        log.warning("talking")
        async for text in chat:
            log.warning("heard %s", text)
            await chat.send(text)


def lines(caplog):
    return {record.getMessage(): record for record in caplog.records if record.name == "shop"}


async def test_each_request_has_one_id_across_tasks_threads_and_its_answer(serving, caplog):
    GATE.clear()
    async with serving(App(Api, config=CONFIG)) as (client, _):
        one, two = await asyncio.gather(client.call("GET", "/a/wait/1"), client.call("GET", "/a/wait/2"))
        quiet = await client.call("GET", "/a/quiet")
        plain = await client.call("GET", "/a/plain/x", headers={"x-request-id": "mine", **PARENT})
    found = lines(caplog)
    for item, reply in (("1", one), ("2", two)):
        ids = {found[f"{word} {item}"].request_id for word in ("before", "after", "thread", "child")}
        assert ids == {reply.headers["x-request-id"]}
    assert one.headers["x-request-id"] != two.headers["x-request-id"]
    # A silent request has no id, and nothing of a client is taken.
    assert "x-request-id" not in quiet.headers
    assert plain.headers["x-request-id"] == found["plain x"].request_id
    assert plain.headers["x-request-id"] not in ("mine", TRACE)


async def test_a_fault_a_refusal_and_what_follows_keep_the_id(serving, caplog):
    async with serving(App(Api, config=CONFIG)) as (client, _):
        broken = await client.call("GET", "/a/broken")
        taken = await client.call("POST", "/a/taken")
        added = await client.call("POST", "/a/add")
        stream = await client.call("GET", "/a/flow")
        for _ in range(100):
            if {"caught", "followed"} <= lines(caplog).keys():
                break
            await asyncio.sleep(0.01)
    assert broken.status == 500
    failed = next(one for one in caplog.records if "failed, request" in one.getMessage())
    assert failed.request_id == broken.headers["x-request-id"]
    assert failed.getMessage().endswith(failed.request_id)
    found = lines(caplog)
    assert found["followed"].request_id == found["adding"].request_id == added.headers["x-request-id"]
    assert found["caught"].request_id not in ("-", found["adding"].request_id)
    assert stream.status == 200
    assert found["streaming"].request_id != "-"
    assert taken.status == 409


async def test_a_session_has_one_id_for_all_its_messages(serving, caplog):
    async with serving(App(Api, config=CONFIG)) as (client, _):
        async with open_socket(client, "/a/talk") as sock:
            sock.send(json.dumps("hi"))
            assert await asyncio.to_thread(sock.message) == "hi"
    found = lines(caplog)
    assert found["talking"].request_id == found["heard hi"].request_id != "-"


async def test_the_trace_id_of_a_trusted_caller_is_the_id(serving, caplog):
    config = CONFIG + '[pulse]\nenabled = true\ntrust = ["127.0.0.1"]\n'
    async with serving(App(Api, config=config)) as (client, _):
        reply = await client.call("GET", "/a/plain/y", headers=PARENT)
    assert lines(caplog)["plain y"].request_id == TRACE == reply.headers["x-request-id"]


def test_a_line_outside_a_request_has_a_dash_and_an_app_may_give_its_own(caplog):
    App(Api, config=CONFIG)
    log.warning("outside")
    log.warning("own", extra={"request_id": "theirs"})
    assert lines(caplog)["outside"].request_id == "-"
    assert lines(caplog)["own"].request_id == "theirs"


APP = '''
import asyncio, logging, sys, json, ssl, urllib.request
from vector2 import App, query, unit

log = logging.getLogger("shop")

@unit(path="/a")
class Api:
    @query(path="/go/{item}", public=True)
    async def go(self, item: str) -> int:
        log.warning("went %s", item)
        INFO
        raise KeyError("lost")

def ask(url):
    context = ssl.create_default_context()
    context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
    try:
        urllib.request.urlopen(url, context=context)
    except urllib.error.HTTPError as error:
        print(error.headers["x-request-id"])

async def main():
    app = App(Api, config=open(sys.argv[1]).read())
    if sys.argv[2] == "own":
        logging.basicConfig(format="OWN %(request_id)s %(message)s", stream=sys.stderr)
    async with app.serve(port=0) as server:
        await asyncio.to_thread(ask, f"https://127.0.0.1:{server.port}/a/go/secret-path")
    log.warning("stopped")

asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop)
'''


# What a test adds to the handler of `APP`.
APP_LINES = {"info": "pass"}


def ran(tmp_path, form, own=""):
    (tmp_path / "vector.toml").write_text(CONFIG + f'log = "{form}"\n', encoding="utf-8")
    (tmp_path / "main.py").write_text(APP.replace("INFO\n", APP_LINES["info"] + "\n"), encoding="utf-8")
    done = subprocess.run(
        [sys.executable, "main.py", str(tmp_path / "vector.toml"), own], cwd=tmp_path, capture_output=True, text=True,
        timeout=60, env=os.environ,
    )
    assert done.returncode == 0, done.stderr
    return done.stdout.strip(), done.stderr


def test_the_text_form_is_the_line_with_the_id_behind(tmp_path):
    identity, said = ran(tmp_path, "text")
    assert f"went secret-path request_id={identity}\n" in said
    assert f"failed, request {identity} request_id={identity}\n    Traceback" in said
    assert "\nstopped\n" in said


def test_the_json_form_is_one_object_for_each_line(tmp_path):
    identity, said = ran(tmp_path, "json")
    records = [json.loads(line) for line in said.splitlines() if line.startswith("{")]
    went = next(one for one in records if one["message"] == "went secret-path")
    assert (went["level"], went["logger"], went["request_id"], went["route"], went["kind"]) == (
        "WARNING", "shop", identity, "/a/go/{item}", "request")
    assert went["timestamp"].endswith("Z")
    failed = next(one for one in records if "failed" in one["message"])
    assert failed["request_id"] == identity and failed["exception"].startswith("Traceback")
    assert "request_id" not in next(one for one in records if one["message"] == "stopped")


def test_vector_studio_gets_info_lines_with_a_level_in_dev(tmp_path, monkeypatch):
    monkeypatch.setitem(APP_LINES, "info", 'log.info("came %s", item)')
    monkeypatch.setenv("VECTOR2_DEV_LOG", "json-info")
    monkeypatch.delenv("VECTOR2_FLAVOR", raising=False)
    _, said = ran(tmp_path, "text")
    records = [json.loads(line) for line in said.splitlines() if line.startswith("{")]
    assert next(one for one in records if one["message"] == "came secret-path")["level"] == "INFO"


def test_an_app_that_configures_logging_keeps_its_format(tmp_path):
    identity, said = ran(tmp_path, "json", "own")
    assert f"OWN {identity} went secret-path" in said


@pytest.mark.parametrize("form", ["xml", "JSON"])
def test_an_unknown_form_does_not_start(form):
    with pytest.raises(Exception, match="log"):
        App(Api, config=CONFIG + f'log = "{form}"\n')


@pytest.mark.skipif(not os.environ.get("VECTOR2_TEST_EVENTS"), reason="VECTOR2_TEST_EVENTS is not set")
async def test_a_listener_that_a_module_runs_has_an_id_of_its_own(serving, caplog):
    from test_events import CONFIG as STORED, TOKENS, Paid
    from vector2 import Send
    from vector2.events import listen

    @service
    class Hears:
        @listen
        async def take(self, paid: Paid) -> None:
            log.warning("took %s", paid.order)

    @unit(path="/pay")
    class Pays:
        paid: Send[Paid]

        @command
        async def one(self) -> None:
            log.warning("paying")
            await self.paid(Paid(1))

    async with serving(App(Pays, Hears, config=STORED, tokens=TOKENS)) as (client, _):
        assert (await client.call("POST", "/pay/one", None, client.bearer("a"))).status in (200, 204)
        for _ in range(500):
            if "took 1" in lines(caplog):
                break
            await asyncio.sleep(0.01)
    found = lines(caplog)
    assert found["took 1"].request_id not in ("-", found["paying"].request_id)
