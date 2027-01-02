"""The variables window of a debugger, stopped in a route that was sent a password:
a `Secret` shows no value, also when it is opened, while a value beside it shows."""

import json
import urllib.request
from pathlib import Path

import pytest

pytest.importorskip("debugpy")

from debug_client import Debugger  # noqa: E402
from test_dev_debug import CONFIG, asked, free_port, line_of  # noqa: E402
from test_dev_reload import _TLS, dev  # noqa: E402

APP = """
from dataclasses import dataclass

from vector2 import App, Secret, command, unit


@dataclass
class Login:
    name: str
    password: Secret


@unit
class Door:
    @command(public=True)
    async def enter(self, login: Login) -> str:
        secret = login.password
        kept = [secret, {"again": secret}]
        return login.name  # stop


app = App(Door)
"""
HIDDEN = "canary-hidden-5527"


class Posted:
    """What `asked` calls."""

    def __init__(self, url: str):
        self.url = url

    def get(self, path: str):
        body = json.dumps({"name": "canary-shown", "password": HIDDEN}).encode()
        request = urllib.request.Request(self.url + path, body, {"content-type": "application/json"})
        with urllib.request.urlopen(request, context=_TLS, timeout=20) as reply:
            return json.loads(reply.read())


def opened(one: Debugger, reference: int, depth: int) -> list[str]:
    """Every name and value behind a variable, as an editor opens them."""
    seen = []
    for found in one.ask("variables", variablesReference=reference).get("variables", []):
        seen.append(f"{found['name']}={found['value']}")
        if depth and found["variablesReference"]:
            seen += opened(one, found["variablesReference"], depth - 1)
    return seen


def test_a_secret_opened_in_the_debugger_shows_no_value(tmp_path: Path) -> None:
    (tmp_path / "app.py").write_text(APP)
    (tmp_path / "vector.toml").write_text(CONFIG)
    port = free_port()
    with dev(tmp_path, "--debug", str(port)) as running:
        one = Debugger(port)
        try:
            assert one.attach(tmp_path / "app.py", line_of(APP, "# stop")) == [True]
            thread, box = asked(Posted(running.url), "/door/enter")
            stopped = one.event("stopped")["threadId"]
            frame = one.ask("stackTrace", threadId=stopped)["stackFrames"][0]
            seen = []
            for scope in one.ask("scopes", frameId=frame["id"])["scopes"]:
                if scope["name"] == "Locals":
                    seen += opened(one, scope["variablesReference"], 4)
            # What a developer types in the watch window: the value of the secret itself.
            watched = one.ask("evaluate", expression="f'{secret} {secret!r} {login}'", frameId=frame["id"])
            one.go_on(stopped)
            thread.join(20)
            one.leave()
        finally:
            one.close()
    text = "\n".join([*seen, watched["result"]])
    assert box == ["canary-shown"]
    assert "canary-shown" in text and "secret=" in text, text
    assert HIDDEN not in text, text
