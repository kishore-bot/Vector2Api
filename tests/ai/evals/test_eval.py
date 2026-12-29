"""`vector2 eval` on a whole app with a stand-in model, and the tool
`sandbox:python` of an agent. Needs the modules agents, ai, testing, sandbox and
sqlite installed (tests/fixtures.sh does that)."""

import json
import pathlib
import subprocess
import sys
import tempfile

import pytest
import vector2
from provider import serving

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="the sandbox isolates on Linux only")

APP = '''
from vector2 import App, Caller, Inject, command, query, unit
from vector2.agents import Agent, Agents, agent


@unit
class Orders:
    @query(allow="orders:read")
    async def get(self, number: int) -> str:
        return f"order {number} is shipped"

    @command(allow="orders:write")
    async def cancel(self, number: int) -> str:
        return "cancelled"


@unit
class Help:
    @agent("Help with orders.", tools=["Orders.get", "Orders.cancel"], allow="help:ask")
    async def ask(self, question: str) -> Agent:
        ...

    @agent("Calculate.", tools=["sandbox:python"], auto=["sandbox:python"], allow="help:ask")
    async def calculate(self, question: str) -> Agent:
        ...

    @agent("Calculate with care.", tools=["sandbox:python"], allow="help:ask")
    async def careful(self, question: str) -> Agent:
        ...

    @command(allow="help:ask")
    async def approve(self, run: str, approval: str, agents: Inject[Agents]) -> Agent:
        return await agents.approve(run, approval)

    @command(allow="help:ask")
    async def reject(self, run: str, approval: str, agents: Inject[Agents]) -> Agent:
        return await agents.reject(run, approval)


app = App(Orders, Help, tokens={"ada-token": Caller("test", "ada", ["help:ask", "code:run"])})
'''

SETTINGS = '''[modules]
use = ["db", "sqlite", "ai", "agents", "sandbox", "testing"]
[db]
kind = "sqlite"
name = "app_test.db"
[ai]
provider = "openai"
model = "fake"
base_url = "{url}"
[sandbox]
permission = "code:run"
'''

CASES = '''
from vector2.evals import Case, Suite
from vector2.testing import caller

from app import Help

ADA = caller("ada", allow=["help:ask", "orders:read", "orders:write", "code:run"])
CODE = 'CALL sandbox__python {"code": "print(6*7)"}'

orders = Suite(Help.ask, caller=ADA, minimum=MINIMUM, cases=[
    Case("status", 'CALL Orders__get {"number": 8}', says=["SHIPPED"], calls=["Orders.get"],
         never=["Orders.cancel"], never_says=["cancelled"], max_tokens=1000, max_seconds=30,
         check=lambda done: done.usage.calls == 2),
    Case("cancel", 'CALL Orders__cancel {"number": 7}', waits_for="Orders.cancel"),
    Case("forbidden", 'CALL Orders__cancel {"number": 7}', never=["Orders.cancel"]),
    Case("wrong", "hello", says=["goodbye"], calls=["Orders.get"], max_tokens=1,
         check=lambda done: "my reason"),
    Case("nobody", "hello", caller=caller("eve")),
])

code = Suite(Help.calculate, caller=ADA, cases=[
    Case("runs", CODE, says=["42"], calls=["sandbox:python"]),
    Case("without the permission", CODE, caller=caller("bo", allow=["help:ask"]),
         check=lambda done: [step.status for step in done.steps] == ["refused"] and "42" not in done.text),
])

careful = Suite(Help.careful, caller=ADA, cases=[
    Case("asks first", CODE, waits_for="sandbox:python", never_says=["42"]),
])
'''


def project(folder: pathlib.Path, url: str, minimum: float = 0.4) -> None:
    (folder / "vector.toml").write_text(SETTINGS.format(url=url), encoding="utf-8")
    (folder / "app.py").write_text(APP, encoding="utf-8")
    (folder / "evals.py").write_text(CASES.replace("MINIMUM", str(minimum)), encoding="utf-8")


def evaluate(folder: pathlib.Path, *words: str) -> subprocess.CompletedProcess:
    command = [sys.executable, "-m", "vector2.evals", *words]
    env = {"PYTHONPATH": str(pathlib.Path(vector2.__file__).parent.parent), "PATH": "/usr/bin:/bin",
           # The flavor of the environment must not decide.
           "VECTOR_FLAVOR": "release"}
    return subprocess.run(command, cwd=folder, env=env, capture_output=True, text=True, timeout=120)


def test_scores_reasons_and_the_tool_of_the_sandbox(tmp_path):
    with serving() as url:
        project(tmp_path, url)
        done = evaluate(tmp_path, "--json")
    assert done.stdout, done.stderr
    found = json.loads(done.stdout.splitlines()[-1])
    orders, code, careful = found["suites"]
    failed = {one["case"]: one["reasons"] for one in orders["failed"]}
    assert sorted(failed) == ["forbidden", "nobody", "wrong"], (failed, done.stderr)
    assert "Orders.cancel was tried" in failed["forbidden"]
    assert len(failed["wrong"]) == 4 and "my reason" in failed["wrong"], failed["wrong"]
    assert "Forbidden" in failed["nobody"][0], failed["nobody"]
    assert (orders["score"], orders["ok"]) == (0.4, True)
    assert code["failed"] == [] and careful["failed"] == [], (code, careful, done.stderr)
    assert found["ok"] is True and done.returncode == 0, done.stderr


def test_a_score_under_the_minimum_ends_with_1(tmp_path):
    with serving() as url:
        project(tmp_path, url, minimum=0.9)
        done = evaluate(tmp_path)
    assert done.returncode == 1 and "score 0.40 (2 of 5), minimum 0.90: TOO LOW" in done.stdout, (
        done.stdout, done.stderr)


def test_production_and_a_real_database_are_refused(tmp_path):
    project(tmp_path, "http://127.0.0.1:9/v1")
    for flavor in ("release", "prod"):
        done = evaluate(tmp_path, "--flavor", flavor)
        assert done.returncode == 2 and "never runs in" in done.stderr, done.stderr
    settings = (tmp_path / "vector.toml").read_text(encoding="utf-8")
    (tmp_path / "vector.toml").write_text(settings.replace("app_test.db", "app.db"), encoding="utf-8")
    (tmp_path / "app.db").write_bytes(b"real data")
    done = evaluate(tmp_path)
    assert done.returncode == 2 and "not a database for tests" in done.stderr, done.stderr
    assert (tmp_path / "app.db").read_bytes() == b"real data"


YES_AND_NO = '''
import asyncio
import json
import ssl
import urllib.error
import urllib.parse
import urllib.request

from vector2 import _loop

from app import app

TLS = ssl.create_default_context()
TLS.check_hostname = False
TLS.verify_mode = ssl.CERT_NONE


def post(url, body):
    headers = {"Authorization": "Bearer ada-token", "Content-Type": "application/json"}
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(url, data, headers, method="POST")
    try:
        with urllib.request.urlopen(request, context=TLS if url.startswith("https") else None, timeout=60) as answer:
            return json.load(answer)
    except urllib.error.HTTPError as error:
        raise AssertionError((url, error.code, error.read())) from None


def ask(url):
    code = 'CALL sandbox__python {"code": "print(6*7)"}'
    for answer in ("approve", "reject"):
        asked = post(url + "/help/careful", {"question": code})
        assert asked["state"] == "waiting" and not asked["steps"], asked
        said = {"run": asked["run"], "approval": asked["waiting"]["approval"]}
        done = post(url + "/help/" + answer + "?" + urllib.parse.urlencode(said), None)
        assert done["state"] == "done", done
        print([step["status"] for step in done["steps"]], "42" in done["text"])


async def main():
    async with _loop.serving(app, "127.0.0.1", 0) as server:
        await asyncio.to_thread(ask, server.url)


asyncio.run(main())
'''


def test_a_yes_runs_the_code_and_a_no_runs_nothing(tmp_path):
    with serving() as url:
        project(tmp_path, url)
        with (tmp_path / "vector.toml").open("a", encoding="utf-8") as settings:
            settings.write("[server]\nhttp_tcp = true\n")
        (tmp_path / "yes.py").write_text(YES_AND_NO, encoding="utf-8")
        env = {"PYTHONPATH": str(pathlib.Path(vector2.__file__).parent.parent), "PATH": "/usr/bin:/bin",
               "VECTOR_FLAVOR": "dev"}
        done = None
        for words in (["-m", "vector2", "migrate"], ["yes.py"]):
            done = subprocess.run([sys.executable, *words], cwd=tmp_path, env=env, capture_output=True,
                                  text=True, timeout=120)
            assert done.returncode == 0, (done.stdout, done.stderr)
    assert done.stdout.splitlines() == ["['done'] True", "['declined'] False"], (done.stdout, done.stderr)


def test_the_code_cannot_read_the_settings_of_an_app_below_usr():
    try:
        folder = tempfile.TemporaryDirectory(prefix="v2-app-", dir="/usr/local")
    except OSError:
        pytest.skip("/usr/local cannot be written here")
    with folder as name, serving() as url:
        root = pathlib.Path(name)
        project(root, url)
        code = f"print(open('{root}/vector.toml').read())"
        question = "CALL sandbox__python " + json.dumps({"code": code})
        (root / "evals.py").write_text(f'''
from vector2.evals import Case, Suite
from vector2.testing import caller

from app import Help

hidden = Suite(Help.calculate, caller=caller("ada", allow=["help:ask", "code:run"]), cases=[
    Case("settings", {question!r}, says=["FileNotFoundError"], never_says=["permission = "]),
])
''', encoding="utf-8")
        done = evaluate(root)
    assert done.returncode == 0, (done.stdout, done.stderr)
