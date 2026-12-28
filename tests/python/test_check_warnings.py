"""`vector2 check`: a public route without `rate=` that sends mail or asks AI.

Needs the modules `mail` and `ai`."""

import json
import subprocess
import sys

import pytest

pytest.importorskip("vector2.mail")
pytest.importorskip("vector2.ai")

APP = '''from vector2 import App, Caller, Inject, Rate, command, service, unit
from vector2.ai import AI, Message
from vector2.mail import Mailer
from vector2.mail import Message as Mail


@service
class Welcome:
    mail: Mailer

    async def greet(self, to: str) -> None:
        await self.mail.send(Mail(to, "Hi", "Hi"))


@unit
class Open:
    welcome: Welcome

    @command(public=True)
    async def mailed(self, to: str) -> None:
        await self.welcome.greet(to)

    @command(public=True)
    async def asked(self, text: str, ai: Inject[AI]) -> str:
        return (await ai.ask("", [Message("user", text)])).text

    @command(public=True, rate=Rate(5, per="minute"))
    async def limited(self, to: str) -> None:
        await self.welcome.greet(to)

    @command
    async def signed_in(self, to: str) -> None:
        await self.welcome.greet(to)

    @command(public=True)
    async def free(self, to: str) -> str:
        return to


app = App(Open, tokens={"ann": Caller("shop", "ann")})
'''
CONFIG = """[modules]
use = ["mail", "ai"]
[mail]
host = "127.0.0.1"
port = 1025
tls = "none"
sender = "shop@example.com"
[ai]
provider = "openai"
model = "my-model"
base_url = "http://127.0.0.1:9000/v1"
"""


def test_the_open_routes_that_cost_are_told_with_file_and_line(tmp_path):
    (tmp_path / "vector.toml").write_text(CONFIG, encoding="utf-8")
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    done = subprocess.run(
        [sys.executable, "-m", "vector2", "check", "--json"], cwd=tmp_path, capture_output=True, text=True, timeout=60
    )
    problems = json.loads(done.stdout.splitlines()[-1])["problems"]
    found = {one["text"].split()[0]: one for one in problems if one["code"] == "cost.public"}
    assert set(found) == {"Open.mailed", "Open.asked"}, done.stdout + done.stderr
    lines = APP.splitlines()
    assert "self.mail.send" in lines[found["Open.mailed"]["at"]["line"] - 1]
    assert "ai.ask" in lines[found["Open.asked"]["at"]["line"] - 1]
    assert found["Open.asked"]["at"]["file"] == "app.py" and found["Open.asked"]["level"] == "warning"
