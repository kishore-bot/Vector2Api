"""Runs the example of docs/ai.md: its vector.toml, `vector2 migrate` and its app,
with a model on this computer in the place of the provider."""

import asyncio
import contextlib
import importlib.util
import json
import os
import re
import subprocess
import sys
import threading
import tomllib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

pytest.importorskip("vector2.ai")
pytest.importorskip("vector2.agents")

PAGE = (Path(__file__).resolve().parents[2] / "docs" / "ai.md").read_text(encoding="utf-8")


def blocks(language: str) -> list[str]:
    return re.findall(rf"^```{language}\n(.*?)^```", PAGE, re.M | re.S)


def changed(text: str, old: str, new: str) -> str:
    assert old in text, old
    return text.replace(old, new)


class Model:
    """Asks for `Orders.cancel` when it has tools and no result yet, else says a text."""

    def __init__(self):
        self.status = 200
        self.text = "Order 7 is cancelled."
        self.asked: list[dict] = []
        self.usage: dict | None = {"prompt_tokens": 10, "completion_tokens": 3}
        self.calls = ("Orders__cancel", '{"order": 7}')


@contextlib.contextmanager
def model():
    seen = Model()

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["content-length"])))
            seen.asked.append({**body, "authorization": self.headers.get("authorization")})
            message = {"content": seen.text}
            if body.get("tools") and not any(one["role"] == "tool" for one in body["messages"]):
                function = {"name": seen.calls[0], "arguments": seen.calls[1]}
                message = {"content": "", "tool_calls": [{"id": "c1", "type": "function", "function": function}]}
            answer = {"choices": [{"message": message, "finish_reason": "stop"}]}
            if seen.usage:
                answer["usage"] = seen.usage
            out = json.dumps(answer).encode()
            self.send_response(seen.status)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(out)))
            self.end_headers()
            self.wfile.write(out)

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield seen, f"http://127.0.0.1:{server.server_address[1]}/v1"
    finally:
        server.shutdown()
        server.server_close()


@contextlib.contextmanager
def app_of_the_page(folder: Path, monkeypatch, url: str, more: str = "", code: str = ""):
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    monkeypatch.chdir(folder)
    config = changed(blocks("toml")[0], "http://127.0.0.1:9000/v1", url) + more
    (folder / "vector.toml").write_text(config, encoding="utf-8")
    (folder / "app.py").write_text(code or blocks("python")[0], encoding="utf-8")
    done = subprocess.run([sys.executable, "-m", "vector2", "migrate"], cwd=folder, capture_output=True, text=True,
                          timeout=60, env={**os.environ, "VECTOR_FLAVOR": "dev"})
    assert done.returncode == 0, (done.stdout, done.stderr)
    spec = importlib.util.spec_from_file_location("guide_ai_app", folder / "app.py")
    module = importlib.util.module_from_spec(spec)
    monkeypatch.setitem(sys.modules, "guide_ai_app", module)
    spec.loader.exec_module(module)
    yield module.app


async def test_the_example_waits_for_a_yes_and_then_cancels(tmp_path, monkeypatch, serving):
    with model() as (seen, url), app_of_the_page(tmp_path, monkeypatch, url) as app:
        async with serving(app) as (client, _):
            ann = client.bearer("ann-token")
            question = {"question": "Cancel order 7"}
            assert (await client.call("POST", "/help/ask", question)).status == 401
            run = (await client.call("POST", "/help/ask", question, ann)).json
            assert (run["agent"], run["state"]) == ("Help.ask", "waiting"), run
            assert (run["waiting"]["tool"], json.loads(run["waiting"]["arguments"])) == ("Orders.cancel", {"order": 7})
            path = f"/help/approve?run={run['run']}&approval={run['waiting']['approval']}"
            done = await client.call("POST", path, headers=ann)
            assert done.status == 200 and done.json["state"] == "done", done.text
            assert done.json["text"] == seen.text and done.json["steps"] == [{"tool": "Orders.cancel", "status": "done"}]
            again = await client.call("POST", path, headers=ann)
            assert (again.status, again.error) == (409, "E_CONFLICT"), again.text
            missing = await client.call("POST", "/help/approve?run=00000000-0000-4000-8000-000000000000&approval=x",
                                        headers=ann)
            assert (missing.status, missing.error) == (404, "E_NOT_FOUND"), missing.text
            line = await client.call("POST", "/help/shorten?text=hello", headers=ann)
            assert line.json == seen.text, line.text


async def test_the_faults_of_the_page(tmp_path, monkeypatch, serving):
    more = 'max_input = 900\nrequests_per_minute = 3\nretries = 0\n'
    with model() as (seen, url), app_of_the_page(tmp_path, monkeypatch, url, more) as app:
        async with serving(app) as (client, _):
            ann = client.bearer("ann-token")
            large = await client.call("POST", "/help/shorten?text=" + "x" * 950, headers=ann)
            assert (large.status, large.error) == (422, "E_VALIDATION"), large.text
            seen.status = 500
            failed = await client.call("POST", "/help/shorten?text=a", headers=ann)
            assert (failed.status, failed.error) == (503, "E_UNAVAILABLE"), failed.text
            run = await client.call("POST", "/help/ask", {"question": "Where is order 7?"}, ann)
            assert run.status == 200 and run.json["state"] == "failed" and run.json["text"], run.text
            seen.status = 200
            assert (await client.call("POST", "/help/shorten?text=b", headers=ann)).status == 200
            over = await client.call("POST", "/help/shorten?text=c", headers=ann)
            assert (over.status, over.error) == (429, "E_RATE_LIMIT"), over.text


async def test_an_answer_without_usage_counts(tmp_path, monkeypatch, serving):
    # A call reserves 1000 tokens. Without the fix, one that reports nothing gives them all back.
    more = 'max_input = 900\nmax_output = 100\ntokens = 1100\n'
    with model() as (seen, url), app_of_the_page(tmp_path, monkeypatch, url, more) as app:
        seen.usage = None
        async with serving(app) as (client, _):
            ann = client.bearer("ann-token")
            assert (await client.call("POST", "/help/shorten?text=a", headers=ann)).status == 200
            over = await client.call("POST", "/help/shorten?text=b", headers=ann)
            assert over.status == 429 and over.error == "E_RATE_LIMIT", over.text


async def test_the_key_is_stored_as_the_page_says(tmp_path, monkeypatch, serving):
    env = {**os.environ, "VECTOR_FLAVOR": "dev"}
    (tmp_path / "vector.toml").write_text(blocks("toml")[0], encoding="utf-8")
    for words, value in ((["init"], ""), (["set", "ai.api_key"], "not-a-real-key")):
        done = subprocess.run([sys.executable, "-m", "vector2", "secrets", *words, "--flavor", "dev"], cwd=tmp_path,
                              input=value, capture_output=True, text=True, timeout=60, env=env)
        assert done.returncode == 0, (words, done.stderr)
    with model() as (seen, url), app_of_the_page(tmp_path, monkeypatch, url) as app:
        async with serving(app) as (client, _):
            reply = await client.call("POST", "/help/shorten?text=a", headers=client.bearer("ann-token"))
            assert reply.status == 200, reply.text
    assert seen.asked[0]["authorization"] == "Bearer not-a-real-key"


async def test_a_typed_answer_of_the_wrong_shape_is_a_500(tmp_path, monkeypatch, serving):
    code = changed(blocks("python")[0], '"Say this in one line: " + text)])', '"Say: " + text)], answer=Order)')
    code = changed(code, "return answer.text", "return answer.state")
    with model() as (seen, url), app_of_the_page(tmp_path, monkeypatch, url, code=code) as app:
        async with serving(app) as (client, _):
            reply = await client.call("POST", "/help/shorten?text=a", headers=client.bearer("ann-token"))
            assert (reply.status, reply.error) == (500, "E_INTERNAL"), reply.text


def test_the_settings_of_the_page_are_those_of_the_code():
    root = Path(__file__).resolve().parents[2] / "modules" / "ai"
    profile = (root / "gateway/src/profile.rs").read_text(encoding="utf-8")
    known = set(re.findall(r'"(\w+)"', profile.split("const KNOWN")[1].split("];")[0]))
    table = PAGE.split("## Settings of `[ai]`")[1].split("`vector2 secrets set")[0]
    first = [row.split("|")[1] for row in table.splitlines() if row.startswith("| `")]
    assert {name for cell in first for name in re.findall(r"`(\w+)`", cell)} == known
    agents = (root / "agents/src/settings.rs").read_text(encoding="utf-8")
    known = set(re.findall(r'^\s+"(\w+)" =>', agents.split("fn from_pairs")[1], re.M))
    table = PAGE.split("| `[agents]` |")[1].split("\n\n")[0]
    first = [row.split("|")[1] for row in table.splitlines() if row.startswith("| `")]
    named = {name for cell in first for name in re.findall(r"`(\w+)`", cell)}
    # The keys of memory are on docs/agent-memory.md.
    assert named | {"memory_notes", "memory_days", "memory_profile"} == known
    assert tomllib.loads(blocks("toml")[0])["modules"]["use"] == ["db", "sqlite", "ai", "agents"]


async def test_a_full_tool_result_does_not_end_the_run(tmp_path, monkeypatch, serving):
    # With the defaults one result may be as large as the whole input of a model call.
    code = changed(blocks("python")[0], 'return Order(order, "cancelled")', 'return Order(order, "x" * 9000)')
    with model() as (seen, url), app_of_the_page(tmp_path, monkeypatch, url, code=code) as app:
        async with serving(app) as (client, _):
            ann = client.bearer("ann-token")
            run = (await client.call("POST", "/help/ask", {"question": "Cancel order 7"}, ann)).json
            path = f"/help/approve?run={run['run']}&approval={run['waiting']['approval']}"
            done = (await client.call("POST", path, headers=ann)).json
            assert done["state"] == "done", done
            given = next(one["content"] for one in seen.asked[-1]["messages"] if one["role"] == "tool")
            assert re.search(r"\[cut: \d+ of \d+ bytes left out\]", given), given[-200:]
            assert len(given) < 8192


@pytest.mark.skipif(sys.platform != "linux", reason="the sandbox is for Linux only")
async def test_an_agent_runs_code_in_the_sandbox(tmp_path, monkeypatch, serving):
    pytest.importorskip("vector2.sandbox")
    code = changed(blocks("python")[0], 'tools=["Orders.get", "Orders.cancel"]',
                   'tools=["sandbox:python"], auto=["sandbox:python"]')
    more = '[sandbox]\npermission = "orders"\n'
    with model() as (seen, url):
        seen.calls = ("sandbox__python", '{"code": "print(6 * 7)"}')
        # The modules of the page, and `sandbox`.
        monkeypatch.setitem(globals(), "PAGE", PAGE.replace('"ai", "agents"]', '"ai", "agents", "sandbox"]'))
        with app_of_the_page(tmp_path, monkeypatch, url, more, code) as app:
            async with serving(app) as (client, _):
                run = (await client.call("POST", "/help/ask", {"question": "6 * 7?"}, client.bearer("ann-token"))).json
                assert run["state"] == "done", run
                given = next(one["content"] for one in seen.asked[-1]["messages"] if one["role"] == "tool")
                assert '"status": 200' in given and "42" in given, given
