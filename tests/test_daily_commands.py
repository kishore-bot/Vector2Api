"""The daily `vector` commands on Windows and Linux: they answer, stop cleanly, and
say in one sentence what needs Linux, never with a traceback."""

import os
import re
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest
from test_dev import NEW_GROUP, STOP_SIGNAL, VECTOR

from vector2 import _native
from vector2.api.certificate import dev_certificate

WINDOWS = sys.platform == "win32"
APP = textwrap.dedent('''\
    from vector2 import App, query, unit

    @unit
    class Hello:
        @query(public=True)
        async def greet(self) -> str:
            return "hi"

    app = App(Hello)
''')


def vector(root: Path, *args: str, timeout: float = 60) -> subprocess.CompletedProcess:
    return subprocess.run([VECTOR, *args], cwd=root, text=True, capture_output=True, timeout=timeout)


def test_run_answers_one_worker_and_stops_cleanly(tmp_path):
    (tmp_path / "app.py").write_text(APP)
    cert, key = dev_certificate(tmp_path)  # what `vector run --flavor dev` uses
    process = subprocess.Popen([VECTOR, "run", "--flavor", "dev", "--port", "0"], cwd=tmp_path,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                               creationflags=NEW_GROUP, env=os.environ | {"PYTHONUNBUFFERED": "1"})
    try:
        line = process.stdout.readline()
        match = re.search(r"https://[^:]+:(\d+)", line)
        assert match, line + process.stderr.read()
        status, _, body = _native.call("GET", f"https://127.0.0.1:{match[1]}/hello/greet", [], b"", str(cert), 10)
        assert (status, body) == (200, b'"hi"')
        process.send_signal(STOP_SIGNAL)
        rest = process.stdout.read()
        assert process.wait(timeout=20) == 0, rest + process.stderr.read()
        assert "stopped, 0 requests cut off" in rest
        assert "Traceback" not in process.stderr.read()
    finally:
        if process.poll() is None:
            process.kill()
            process.wait(timeout=10)
        process.stdout.close()
        process.stderr.close()


@pytest.mark.parametrize("args", [("db", "status"), ("db", "doctor"), ("jobs", "list")])
def test_database_commands_say_what_is_missing(tmp_path, args):
    (tmp_path / "app.py").write_text(APP)
    result = vector(tmp_path, *args)
    assert result.returncode == 1
    assert "[database]" in result.stderr and "Traceback" not in result.stderr


def test_check_passes_on_a_good_app(tmp_path):
    (tmp_path / "app.py").write_text(APP)
    result = vector(tmp_path, "check")
    assert result.returncode == 0 and "Traceback" not in result.stderr


@pytest.mark.skipif(not WINDOWS, reason="the Windows answers of commands that need Linux")
@pytest.mark.parametrize("args", [("mcp",), ("guard", "activity"), ("pulse",)])
def test_linux_only_commands_stop_with_one_sentence_on_windows(tmp_path, args):
    (tmp_path / "app.py").write_text(APP)
    result = vector(tmp_path, *args)
    assert result.returncode == 1
    assert "needs Linux" in result.stderr + result.stdout and "Use WSL" in result.stderr + result.stdout
    assert "Traceback" not in result.stderr


def test_a_blocked_engine_stops_with_one_sentence(monkeypatch, capsys):
    """Windows Application Control can refuse the engine file. The command must say
    so in one line; `doctor` still runs and reports the engine as failed."""
    from vector2.cli import entry

    class Blocked:
        def find_spec(self, name, path=None, target=None):
            if name == "vector2.cli.main":
                raise ImportError("DLL load failed while importing _native: policy blocked this file.")
            return None

    monkeypatch.setattr(sys, "meta_path", [Blocked(), *sys.meta_path])
    monkeypatch.delitem(sys.modules, "vector2.cli.main", raising=False)
    assert entry.main(["check"]) == 1
    err = capsys.readouterr().err
    assert err.count("\n") == 1 and "engine cannot load" in err and "vector doctor" in err
    monkeypatch.setitem(sys.modules, "vector2._native", None)  # the doctor's own engine check fails
    assert entry.main(["doctor"]) == 1
    out = capsys.readouterr().out
    assert "FAIL  engine: cannot load" in out and "Traceback" not in out


@pytest.mark.skipif(not WINDOWS, reason="the Windows answer to several workers")
def test_several_workers_say_they_need_linux(tmp_path):
    (tmp_path / "app.py").write_text(APP)
    (tmp_path / "vector.toml").write_text("[server]\nport = 0\n\n[flavors.dev.server]\nworkers = 2\n")
    result = vector(tmp_path, "run", "--flavor", "dev", timeout=60)
    assert result.returncode == 1
    assert "Several workers need Linux" in result.stderr and "Traceback" not in result.stderr
