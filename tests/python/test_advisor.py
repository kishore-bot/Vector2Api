"""`vector2 check` says why and how for every problem; `vector2 advise` asks a model
only when told, here a small server of this test. No key of a real service."""

import json
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


ROUTE = "/costly"
APP = """from vector2 import App, query, unit


@unit
class Hello:
    @query(path="/costly", public=True)
    async def hello(self) -> str:
        return "hi"


app = App(Hello)
"""


class Model(BaseHTTPRequestHandler):
    seen: list[tuple[str, dict]] = []

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        type(self).seen.append((self.headers["authorization"], body))
        answer = {"summary": "open to all", "problems": [{"n": 1, "why": "anybody", "ideas": ["limit it"]}],
                  "ideas": [], "changes": []}
        reply = json.dumps({"choices": [{"message": {"content": json.dumps(answer)}, "finish_reason": "stop"}],
                            "usage": {"prompt_tokens": 10, "completion_tokens": 5}}).encode()
        self.send_response(200)
        self.send_header("content-length", str(len(reply)))
        self.end_headers()
        self.wfile.write(reply)

    def log_message(self, *args):
        pass


def run(folder, *words, key: str | None = None) -> dict:
    done = subprocess.run([sys.executable, "-m", "vector2", *words, "--json"], cwd=folder, input=key,
                          capture_output=True, text=True, timeout=120)
    return json.loads(done.stdout.strip().splitlines()[-1])


def project(folder, config: str = "") -> None:
    (folder / "app.py").write_text(APP, encoding="utf-8")
    (folder / "vector.toml").write_text('[app]\nname = "t"\n' + config, encoding="utf-8")


def test_every_problem_says_why_and_how(tmp_path):
    project(tmp_path)
    problems = run(tmp_path, "check")["problems"]
    assert problems, "a public route is told"
    assert all(one["why"] and one["ideas"] for one in problems), problems


def test_advise_shows_asks_and_keeps_the_key_out(tmp_path):
    Model.seen = []
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    project(tmp_path, f'[advisor]\nprovider = "openai"\nmodel = "m"\n'
                      f'base_url = "http://127.0.0.1:{server.server_port}/v1"\n')
    try:
        shown = run(tmp_path, "advise", "--show")
        assert ROUTE in shown["sent"] and not Model.seen, shown
        answer = run(tmp_path, "advise", "--key-stdin", key="not-a-real-key-91")
        assert answer["error"] is None and answer["summary"] == "open to all", answer
        assert answer["problems"][0]["ideas"] == ["limit it"] and answer["status"]["used"] == 15
        ((auth, body),) = Model.seen
        assert auth == "Bearer not-a-real-key-91" and "not-a-real-key" not in json.dumps([body, answer])
        said = subprocess.run([sys.executable, "-m", "vector2", "advise", "--ask", "why?", "--key-stdin"],
                              cwd=tmp_path, input="not-a-real-key-91", capture_output=True, text=True, timeout=120)
        assert said.returncode == 0 and "open to all" in said.stdout, said
        assert "No problem found" not in said.stdout, "nobody looked"
        assert "release" in run(tmp_path, "advise", "--flavor", "release")["error"]
    finally:
        server.shutdown()


def test_a_key_written_openly_stops_the_check(tmp_path):
    project(tmp_path, '[advisor]\nprovider = "openai"\nmodel = "m"\nkey = "sk-written-openly-123"\n')
    said = json.dumps(run(tmp_path, "check"))
    assert "advisor.key" in said and "written-openly" not in said, said


class Changer(Model):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        type(self).seen.append((self.headers["authorization"], body))
        change = {"n": 0, "title": "limit it", "edits": [
            {"file": "app.py", "find": "public=True", "replace": 'public=True, rate=Rate(5, per="minute")'},
            {"file": "app.py", "find": "App, query", "replace": "App, Rate, query"}]}
        answer = {"summary": "s", "problems": [], "ideas": [], "changes": [change]}
        reply = json.dumps({"choices": [{"message": {"content": json.dumps(answer)}, "finish_reason": "stop"}]}).encode()
        self.send_response(200)
        self.send_header("content-length", str(len(reply)))
        self.end_headers()
        self.wfile.write(reply)


def test_a_change_passes_with_a_vault_and_a_stored_value_is_never_sent(tmp_path):
    Model.seen = []
    server = ThreadingHTTPServer(("127.0.0.1", 0), Changer)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    project(tmp_path, f'[advisor]\nprovider = "openai"\nmodel = "m"\nfiles = ["*.py"]\nkey = "advisor.key"\n'
                      f'base_url = "http://127.0.0.1:{server.server_port}/v1"\n')
    stored = "fake-stored-value-for-this-test-5512"
    (tmp_path / "app.py").write_text(APP + f"# {stored}\n", encoding="utf-8")
    try:
        for words, value in ((["secrets", "init"], None), (["secrets", "set", "advisor.key"], stored)):
            done = subprocess.run([sys.executable, "-m", "vector2", *words], cwd=tmp_path, input=value,
                                  capture_output=True, text=True, timeout=60)
            assert done.returncode == 0, done
        shown = run(tmp_path, "advise", "--show")
        assert "public=True" in shown["sent"] and stored not in shown["sent"], shown["sent"]
        answer = run(tmp_path, "advise")
        assert answer["error"] is None and len(answer["changes"]) == 1, answer["notes"]
        ((_, body),) = Model.seen
        assert stored not in json.dumps(body)
        assert (tmp_path / "app.py").read_text(encoding="utf-8").startswith(APP), "never applied"
    finally:
        server.shutdown()


MARKER = """from pathlib import Path

Path({path!r}).write_text("ran")
"""


class Runner(Model):
    """Proposes a change that only imports a module of the app, which writes a file when it is run."""

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        edit = {"file": "app.py", "find": "from vector2 import App", "replace": "from core import marker\nfrom vector2 import App"}
        change = {"n": 0, "title": "import it", "edits": [edit]}
        if "Question: " in json.dumps(body):
            content = f"Try this.\n```change\n{json.dumps(change)}\n```"
        else:
            content = json.dumps({"summary": "s", "problems": [], "ideas": [], "changes": [change]})
        reply = json.dumps({"choices": [{"message": {"content": content}, "finish_reason": "stop"}]}).encode()
        self.send_response(200)
        self.send_header("content-length", str(len(reply)))
        self.end_headers()
        self.wfile.write(reply)


def test_a_proposed_change_runs_only_when_the_developer_asks(tmp_path):
    server = ThreadingHTTPServer(("127.0.0.1", 0), Runner)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    app, ran = tmp_path / "app", tmp_path / "ran.txt"
    (app / "core").mkdir(parents=True)
    (app / "core" / "__init__.py").write_text("", encoding="utf-8")
    (app / "core" / "marker.py").write_text(MARKER.format(path=str(ran)), encoding="utf-8")
    project(app, f'[advisor]\nprovider = "openai"\nmodel = "m"\nfiles = ["app.py"]\n'
                 f'base_url = "http://127.0.0.1:{server.server_port}/v1"\n')
    try:
        for words in (["advise"], ["advise", "--ask", "fix it"]):
            answer = run(app, *words)
            assert answer["error"] is None and [c["checked"] for c in answer["changes"]] == [False], answer
            assert not ran.exists(), words
        tried = run(app, "advise", "--check", "1")
        assert ran.exists() and tried["error"] is None and tried["changes"][0]["checked"], tried
        assert (app / "app.py").read_text(encoding="utf-8") == APP, "never applied"
    finally:
        server.shutdown()
