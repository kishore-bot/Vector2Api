"""Agent memory by meaning (docs/agent-memory.md): the example of the page on SQLite and on
PostgreSQL with `Memory(recall=1, by="meaning")`, and a model on this computer."""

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
from conftest import own_database

pytest.importorskip("vector2.ai")
pytest.importorskip("vector2.agents")

PAGE = (Path(__file__).resolve().parents[2] / "docs" / "agent-memory.md").read_text(encoding="utf-8")
CODE = re.findall(r"^```python\n(.*?)^```", PAGE, re.M | re.S)[0]
APP = '\n\nfrom vector2 import App, Caller\n\napp = App(Help, tokens={"ann": Caller("shop", "ann", ()), ' \
      '"bob": Caller("shop", "bob", ()), "other": Caller("globex", "ann", ())})\n'
WORDS = ("tea", "bike", "coffee")


class Model:
    def __init__(self):
        self.down = False
        self.embedded: list[list[str]] = []
        self.chats: list[str] = []


@contextlib.contextmanager
def model():
    seen = Model()

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["content-length"])))
            status = 200
            if self.path.endswith("/embeddings"):
                if seen.down:
                    status, answer = 500, {}
                else:
                    seen.embedded.append(body["input"])
                    answer = {"data": [{"index": at, "embedding": [float(word in text) for word in WORDS] + [0.1]}
                                       for at, text in enumerate(body["input"])]}
            else:
                seen.chats.append(json.dumps(body["messages"]))
                answer = {"choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}],
                          "usage": {"prompt_tokens": 10, "completion_tokens": 3}}
            out = json.dumps(answer).encode()
            self.send_response(status)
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


def database_of(kind: str) -> tuple[str, str]:
    """The module of the database and the lines of `[db]`."""
    if kind == "sqlite":
        return "sqlite", 'kind = "sqlite"\nname = "notes.db"'
    lines = own_database("memory_meaning")[1]
    if lines is None:
        pytest.skip("VECTOR2_TEST_DB is not set")
    return "postgres", lines


def app_of_the_page(folder: Path, monkeypatch, base: str, name: str, embedding: str = 'embedding_model = "e"\n',
                    kind: str = "sqlite"):
    module_name, lines = database_of(kind)
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    monkeypatch.chdir(folder)
    (folder / "vector.toml").write_text(
        f'[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "{module_name}", "ai", "agents"]\n'
        f'[db]\n{lines}\n'
        f'[ai]\nprovider = "openai"\nmodel = "m"\nbase_url = "{base}"\nembedding_base_url = "{base}"\n'
        f"tokens = 1000000\nretries = 0\n{embedding}", encoding="utf-8")
    assert "Memory(recall=20)" in CODE
    code = CODE.replace("Memory(recall=20)", 'Memory(recall=1, by="meaning")')
    (folder / "app.py").write_text(code + APP, encoding="utf-8")
    done = subprocess.run([sys.executable, "-m", "vector2", "migrate"], cwd=folder, capture_output=True, text=True,
                          timeout=60, env={**os.environ, "VECTOR_FLAVOR": "dev"})
    assert done.returncode == 0, (done.stdout, done.stderr)
    spec = importlib.util.spec_from_file_location(name, folder / "app.py")
    module = importlib.util.module_from_spec(spec)
    monkeypatch.setitem(sys.modules, name, module)
    spec.loader.exec_module(module)
    return module.app


@pytest.mark.parametrize("kind", ["sqlite", "postgres"])
async def test_the_closest_note_is_recalled_and_none_is_lost(tmp_path, monkeypatch, serving, kind):
    with model() as (seen, base):
        async with serving(app_of_the_page(tmp_path, monkeypatch, base, f"memory_{kind}", kind=kind)) as (client, _):
            ann = client.bearer("ann")

            async def note(text, who=ann):
                reply = await client.call("POST", f"/help/note?text={text.replace(' ', '+')}", headers=who)
                assert reply.status == 200, reply.text

            async def asked(question):
                reply = await client.call("POST", "/help/ask", {"question": question}, ann)
                assert reply.status == 200 and reply.json["state"] == "done", reply.text
                return seen.chats[-1]

            await note("drinks green tea")
            seen.down = True
            # Stored although the model is down, and the run is not stopped: the newest.
            await note("has a red bike")
            said = await asked("Which tea?")
            assert "red bike" in said and "green tea" not in said, said
            seen.down = False
            said = await asked("Which tea?")
            assert "green tea" in said and "red bike" not in said, said
            # The note that missed its vector went with the question.
            assert seen.embedded[-1] == ["Which tea?", "has a red bike"]
            await note("bob likes tea", client.bearer("bob"))
            assert "bob" not in await asked("Which tea?")
            # The same user id in another tenant.
            await note("globex drinks tea", client.bearer("other"))
            assert "globex" not in await asked("Which tea?")

            calls = len(seen.embedded)
            refused = await client.call("POST", "/help/note?text=password:+hunter2", headers=ann)
            assert refused.status == 422 and len(seen.embedded) == calls, refused.text
            assert (await client.call("POST", "/help/forget", headers=ann)).json == 2
            said = await asked("Which tea?")
            assert "Remembered notes of this user" not in said and len(seen.embedded) == calls, said


async def test_without_an_embedding_model_the_app_does_not_start(tmp_path, monkeypatch, serving, caplog):
    with model() as (_, base):
        app = app_of_the_page(tmp_path, monkeypatch, base, "memory_no_model", embedding="")
        with pytest.raises(Exception, match="agents cannot start"):
            async with serving(app):
                pass
        assert "needs embedding_model in [ai]" in caplog.text


def test_the_settings_of_the_page_are_a_table_that_the_module_takes():
    example = tomllib.loads(re.findall(r"^```toml\n(.*?)^```", PAGE, re.M | re.S)[0])
    assert set(example["agents"]) == {"memory_profile"} and example["ai"]["embedding_model"]
