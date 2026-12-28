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
        assert "release" in run(tmp_path, "advise", "--flavor", "release")["error"]
    finally:
        server.shutdown()


def test_a_key_written_openly_stops_the_check(tmp_path):
    project(tmp_path, '[advisor]\nprovider = "openai"\nmodel = "m"\nkey = "sk-written-openly-123"\n')
    said = json.dumps(run(tmp_path, "check"))
    assert "advisor.key" in said and "written-openly" not in said, said
