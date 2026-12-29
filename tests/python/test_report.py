"""`vector2 report`: a served app fails and gets slow; the report names the engine and the
numbers, and nothing of the app. Pulse needs the built modules."""

import json
import os
import socket
import ssl
import subprocess
import sys
import time
import urllib.error
import urllib.request

import pytest

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

APP = '''import json
import time

from vector2 import App, query, unit


class PatientMissing(Exception):
    pass


@unit(path="/patients")
class Patients:
    @query(path="/own", public=True)
    async def own(self) -> str:
        raise PatientMissing("ann@example.com")

    @query(path="/library", public=True)
    async def library(self) -> str:
        return json.loads("secret-4711")

    @query(path="/fast", public=True)
    async def fast(self) -> str:
        return "ok"


app = App(Patients)
'''


def run(folder, *words):
    done = subprocess.run([sys.executable, "-m", "vector2", "report", *words], cwd=folder, capture_output=True, text=True, timeout=90)
    return done.returncode, done.stdout + done.stderr


def test_a_report_of_a_running_app_names_nothing_of_it(tmp_path):
    with socket.socket() as free:
        free.bind(("127.0.0.1", 0))
        port = free.getsockname()[1]
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    (tmp_path / "vector.toml").write_text(
        '[app]\nname = "clinic"\n[server]\nhttp_tcp = true\n[modules]\nuse = ["pulse"]\n[pulse]\nenabled = true\n', encoding="utf-8")
    code, text = run(tmp_path)
    assert code == 0 and "None of the engine" in text and "no running app" in text, text

    trust = ssl.create_default_context()
    trust.check_hostname, trust.verify_mode = False, ssl.CERT_NONE
    # No keep-alive is needed: each request is its own.
    get = lambda path: urllib.request.urlopen(f"https://127.0.0.1:{port}/patients/{path}", context=trust, timeout=5)
    log = (tmp_path / "log.txt").open("w")
    server = subprocess.Popen([sys.executable, "-m", "vector2", "dev", "--port", str(port)], cwd=tmp_path, stdout=log, stderr=log)
    try:
        for _ in range(150):
            try:
                get("fast")
                break
            except OSError:
                time.sleep(0.1)
        for path in ("own", "own", "library"):
            with pytest.raises(urllib.error.HTTPError) as failed:
                get(path)
            assert failed.value.code == 500
        time.sleep(1.5)
        kept = json.loads((tmp_path / ".vector/faults/faults.json").read_text("utf-8"))
        assert {one["whose"] for one in kept} == {"app", "library"} and "vector2/" not in json.dumps([one["places"][-1] for one in kept]), kept
        code, text = run(tmp_path)
    finally:
        server.terminate()
        server.wait(10)
    assert code == 0 and "Nothing was sent" in text, text
    assert "3 answers with 5xx" in text and "| GET no. 1 |" in text and "modules: pulse" in text, text
    assert "Of the app itself or another library:" in text
    for word in ("atient", "ann@", "4711", "clinic", str(tmp_path)):
        assert word not in text + json.dumps(kept), word

    code, text = run(tmp_path, "--save", "report.md")
    assert code == 0 and (tmp_path / "report.md").read_text("utf-8").startswith("## Report")
    assert run(tmp_path, "--clear")[0] == 0 and not (tmp_path / ".vector/faults/faults.json").exists()


@pytest.mark.skipif(sys.platform == "win32", reason="a terminal of this test needs pty")
@pytest.mark.parametrize(("said", "arrives"), [("yes", True), ("no", False), ("", False)])
def test_send_needs_a_typed_yes_in_a_terminal(tmp_path, said, arrives):
    import pty
    import threading
    from http.server import BaseHTTPRequestHandler, HTTPServer

    seen = []

    class Maker(BaseHTTPRequestHandler):
        def do_POST(self):
            seen.append((self.path, json.loads(self.rfile.read(int(self.headers["content-length"])))))
            self.send_response(200)
            self.send_header("content-length", "2")
            self.end_headers()
            self.wfile.write(b"{}")

        def log_message(self, *args):
            pass

    maker = HTTPServer(("127.0.0.1", 0), Maker)
    threading.Thread(target=maker.serve_forever, daemon=True).start()
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    config = f'[advisor]\nprovider = "vector2"\nbase_url = "http://127.0.0.1:{maker.server_port}/api"\n'
    (tmp_path / "vector.toml").write_text(config, encoding="utf-8")
    try:
        # A program that calls it has no terminal and cannot say yes.
        code, text = run(tmp_path, "--send")
        assert code == 1 and "needs a terminal" in text and not seen, text
        ours, theirs = pty.openpty()
        os.write(ours, f"I pressed save\n{said}\n".encode())
        done = subprocess.run([sys.executable, "-m", "vector2", "report", "--send"], cwd=tmp_path, stdin=theirs, capture_output=True, text=True, timeout=60)
        os.close(ours)
        os.close(theirs)
    finally:
        maker.shutdown()
    assert done.returncode == 0 and "## Report of Vector2API" in done.stdout, done
    assert ("Sent. Thank you." in done.stdout) is arrives and ("Nothing was sent." in done.stdout) is not arrives, done
    assert [(path, form["note"], form["v"]) for path, form in seen] == ([("/api/report", "I pressed save", 1)] if arrives else [])



def test_without_a_terminal_nothing_goes_to_the_real_server(tmp_path):
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    (tmp_path / "vector.toml").write_text('[app]\nname = "x"\n', encoding="utf-8")
    code, text = run(tmp_path, "--send")
    assert code == 1 and "Nothing was sent" in text and "issues/new" in text, text


def test_check_says_that_no_database_is_named(tmp_path):
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    base = '[app]\nname = "x"\n[modules]\nuse = ["db", "sqlite", "jobs"]\n'
    check = lambda: subprocess.run([sys.executable, "-m", "vector2", "check"], cwd=tmp_path, capture_output=True, text=True, timeout=60)
    (tmp_path / "vector.toml").write_text(base, encoding="utf-8")
    said = check()
    assert said.returncode == 1 and 'the module jobs needs a database' in said.stderr and 'kind = "sqlite" and name = "app.db"' in said.stderr, said
    (tmp_path / "vector.toml").write_text(base + '[db]\nkind = "sqlite"\nname = "app.db"\n', encoding="utf-8")
    said = check()
    assert said.returncode == 0, said
    # Another name for the entry is found too.
    (tmp_path / "vector.toml").write_text(base + '[db.work]\nkind = "sqlite"\nname = "app.db"\n[jobs]\ndatabase = "work"\n', encoding="utf-8")
    said = check()
    assert said.returncode == 0, said
