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
