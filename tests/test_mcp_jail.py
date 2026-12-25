"""The tests of a coding agent's proposal run in a sandbox. These tests try to get out of it."""

import socket
import subprocess
import sys
import time

import pytest

from vector2.runtime import sandbox
from vector2.devtools.mcp import runner as mcp_runner
from vector2.devtools.scaffold.new import new_project

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="The sandbox needs Linux namespaces")


# Not the launcher of the sandbox: a fault of ours must fail here, not skip.
_NAMESPACES = """\
import ctypes, os
uid = os.geteuid()
os.unshare(os.CLONE_NEWUSER | os.CLONE_NEWNS)
with open("/proc/self/uid_map", "w") as table:
    table.write(f"1000 {uid} 1")
raise SystemExit(ctypes.CDLL(None).mount(b"tmpfs", b"/tmp", b"tmpfs", 0, None) != 0)
"""


@pytest.fixture(scope="module")
def namespaces():
    """Ubuntu 24.04 and some containers refuse them to a normal user."""
    if subprocess.run([sys.executable, "-I", "-c", _NAMESPACES], capture_output=True).returncode != 0:
        pytest.skip("This system refuses user namespaces")


@pytest.fixture
def run(tmp_path):
    """Runs the body of one test as a proposal, and says how it ended."""

    def outcome(body: str) -> dict:
        folder = tmp_path / "app" / "tests"
        folder.mkdir(parents=True, exist_ok=True)
        lines = "".join(f"    {line}\n" for line in body.splitlines())
        (folder / "test_sample.py").write_text(f"def test_it():\n{lines}", encoding="utf-8")
        return mcp_runner.run_isolated_tests(tmp_path / "app")

    return outcome


def test_a_new_project_passes_inside(namespaces, tmp_path):
    new_project("shop", tmp_path)
    result = mcp_runner.run_isolated_tests(tmp_path / "shop")
    assert result == {"status": "passed", "exit_code": 0, "message": "Tests passed on the Python source snapshot."}


def test_the_files_of_this_computer_are_not_there(namespaces, run, tmp_path):
    secret = tmp_path / "private.txt"
    secret.write_text("private", encoding="utf-8")
    assert run(f"""\
from pathlib import Path
import pytest
for name in ({str(secret)!r}, {str(tmp_path)!r}, "/etc/passwd", "/proc/1/environ", "/root/.ssh", "/home", "/var"):
    assert not Path(name).exists(), name
with pytest.raises(OSError):
    Path("/usr/planted").write_text("x")""")["status"] == "passed"


def test_packages_are_read_only_and_files_do_not_come_back(namespaces, run, tmp_path):
    assert run("""\
from pathlib import Path
import pytest, vector2
with pytest.raises(OSError):
    (Path(vector2.__file__).parent / "planted.py").write_text("x")
Path("made.txt").write_text("x")""")["status"] == "passed"
    assert not (tmp_path / "app" / "made.txt").exists()


def test_no_network_but_an_own_localhost(namespaces, run):
    with socket.create_server(("127.0.0.1", 0)) as server:
        port = server.getsockname()[1]
        assert run(f"""\
import socket
import pytest
for address in (("127.0.0.1", {port}), ("1.1.1.1", 53)):
    with pytest.raises(OSError):
        socket.create_connection(address, 1)
with socket.create_server(("localhost", 0)) as own:
    socket.create_connection(own.getsockname(), 1).close()""")["status"] == "passed"


def test_a_process_that_leaves_the_group_ends_too(namespaces, run, monkeypatch):
    monkeypatch.setattr(mcp_runner, "_TIMEOUT", 4.0)
    mark = f"left-{time.monotonic_ns()}"
    began = time.monotonic()
    result = run(f"""\
import os, subprocess, sys, time
os.setsid()
subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)", {mark!r}])
time.sleep(60)""")
    assert result["status"] == "timeout"
    assert time.monotonic() - began < 8
    time.sleep(0.2)
    assert mark not in subprocess.run(["ps", "-eo", "args"], capture_output=True, text=True, check=True).stdout


def test_a_failure_is_a_failure(run):
    assert run("assert False")["status"] == "failed"


def test_without_namespaces_the_answer_says_so(run, monkeypatch):
    monkeypatch.setattr(sandbox, "_LAUNCHER", "raise SystemExit(1)")
    result = run("pass")
    assert result["status"] == "passed"
    assert "without isolation" in result["message"]


@pytest.mark.parametrize("broken", [{"_JAIL_MB": 1}, {"_NOT_STARTED": 0}])
def test_code_never_runs_outside_when_the_sandbox_itself_fails(namespaces, run, tmp_path, monkeypatch, broken):
    """A proposal could make the copy too large on purpose, to get out."""
    for name, value in broken.items():
        monkeypatch.setattr(mcp_runner, name, value)
    outside = tmp_path / "outside.txt"
    folder = tmp_path / "app"
    folder.mkdir()
    for number in range(30):
        (folder / f"large{number}.py").write_text("#" * 50_000, encoding="utf-8")
    result = run(f"open({str(outside)!r}, 'w').close()" if "_JAIL_MB" in broken else "pass")
    assert result["status"] == "unavailable"
    assert not outside.exists()


def test_the_home_and_project_folders_are_no_packages(monkeypatch, tmp_path):
    home, project, library = tmp_path / "home", tmp_path / "home" / "app", tmp_path / "lib"
    for folder in (project, library):
        folder.mkdir(parents=True)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.chdir(project)
    monkeypatch.setattr(sys, "path", ["", str(project), str(home), str(tmp_path), "/", str(library)])
    found = mcp_runner._packages()
    assert str(library) in found
    assert not {str(project), str(home), str(tmp_path), "/"} & set(found)
