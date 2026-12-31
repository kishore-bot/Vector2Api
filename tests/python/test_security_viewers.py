"""What a viewer reads of a running app: the traces that `otel` sends to a collector,
and what a debugger or a traceback shows of a `Secret`. None of them shows the value.
The canary beside each secret is shown, so that an empty viewer does not pass."""

import asyncio
import copy
import http.server
import importlib.util
import json
import pickle
import threading
import time
import traceback
from dataclasses import asdict, astuple, dataclass
from pathlib import Path

import pytest

from conftest import TCP
from vector2 import App, Secret, command, unit

HIDDEN = "canary-hidden-9931"


@dataclass
class Login:
    name: str
    password: Secret


@unit(path="/")
class Door:
    @command(path="/enter/{name}", public=True)
    async def enter(self, name: str, login: Login) -> str:
        raise RuntimeError(f"cannot enter with {login!r}")


def test_no_way_to_look_at_a_secret_shows_it():
    secret = Secret(HIDDEN)
    login = Login("canary-shown", secret)
    seen = [repr(secret), str(secret), format(secret), f"{secret!r} {secret!a} {secret!s:>40}", repr(login),
            repr([secret]), repr({"a": secret}), repr(asdict(login)), repr(astuple(login)), repr(vars(login))]
    # A debugger opens a value: every name it has, and what is not a method.
    for name in dir(secret):
        value = getattr(secret, name)
        if not callable(value):
            seen.append(repr(value))
    assert not hasattr(secret, "__dict__")
    try:
        keep = [secret, login]
        raise ValueError(keep)
    except ValueError as error:
        seen.append("".join(traceback.TracebackException.from_exception(error, capture_locals=True).format()))
    with pytest.raises(TypeError):
        format(secret, ">40")
    for again in (copy.copy(login), copy.deepcopy(login)):
        seen.append(repr(again))
    with pytest.raises(TypeError):
        pickle.dumps(secret)
    with pytest.raises(TypeError):
        json.dumps(secret)
    assert "canary-shown" in "\n".join(seen)
    assert HIDDEN not in "\n".join(seen)


def installed(name: str) -> bool:
    return (Path(importlib.util.find_spec("vector2").origin).parent / name / "module.toml").is_file()


class Collector(http.server.BaseHTTPRequestHandler):
    sent: list[bytes] = []

    def do_POST(self):
        self.sent.append(self.path.encode() + self.rfile.read(int(self.headers["content-length"])))
        self.send_response(200)
        self.send_header("content-length", "0")
        self.end_headers()

    def log_message(self, *args):
        pass


@pytest.mark.skipif(not (installed("pulse") and installed("otel")), reason="pulse and otel are not installed")
async def test_no_trace_and_no_metric_holds_what_the_client_sent(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    collector = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Collector)
    threading.Thread(target=collector.serve_forever, daemon=True).start()
    config = (f'{TCP}[modules]\nuse = ["pulse", "otel"]\n[pulse]\nenabled = true\nsample_every = 1\n'
              f'[otel]\nendpoint = "http://127.0.0.1:{collector.server_port}"\nevery_s = 1\n')
    try:
        async with serving(App(Door, config=config)) as (client, _):
            answer = await client.call(
                "POST", f"/enter/{HIDDEN}-path", {"name": "a", "password": HIDDEN},
                {"authorization": f"Bearer {HIDDEN}-token", "cookie": f"a={HIDDEN}-cookie", "x-own": HIDDEN},
            )
            assert answer.status == 500
            # A refused request is exported too.
            refused = await client.call("POST", f"/enter/a?q={HIDDEN}-query", {"name": "a", "password": HIDDEN})
            assert refused.status == 422
            until = time.monotonic() + 20
            # The route is the template of the declaration: the canary that shows.
            while not all(any(one.startswith(path) and b"/enter/{name}" in one for one in Collector.sent)
                          for path in (b"/v1/traces", b"/v1/metrics")):
                assert time.monotonic() < until, Collector.sent
                await asyncio.sleep(0.2)
    finally:
        collector.shutdown()
    assert HIDDEN.encode() not in b"".join(Collector.sent)


@dataclass
class Out:
    name: str
    password: Secret


async def test_a_secret_leaves_the_app_in_no_answer(serving, capfd):
    @unit(path="/")
    class Answers:
        @command(path="/out", public=True)
        async def out(self) -> Out:
            return Out("canary-shown", Secret(HIDDEN))

    try:
        async with serving(App(Answers, config=TCP)) as (client, _):
            answer = await client.call("POST", "/out")
    except Exception as error:
        assert "Secret" in str(error), error
        return
    seen, errors = capfd.readouterr()
    assert HIDDEN.encode() not in answer.body, answer.text
    assert HIDDEN not in seen + errors
    pytest.fail(f"a Secret as an answer was accepted: {answer.status} {answer.text}")
