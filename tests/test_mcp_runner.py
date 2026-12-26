import sys
import time
from pathlib import Path

import pytest

from vector2.devtools.mcp import runner as mcp_runner
from vector2.devtools.scaffold.new import new_project

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="MCP runners use Linux process groups")


def _write_test(root, source):
    tests = root / "tests"
    tests.mkdir()
    (tests / "test_sample.py").write_text(source, encoding="utf-8")


def test_generated_project(tmp_path):
    new_project("shop", tmp_path)
    result = mcp_runner.run_tests(tmp_path / "shop")
    assert (result["status"], result["exit_code"]) == ("passed", 0)


def test_test_failure_discards_subprocess_output(tmp_path, capfd):
    _write_test(tmp_path, """\
import sys

def test_fails():
    print("PRIVATE_STDOUT" * 100_000)
    print("PRIVATE_STDERR" * 100_000, file=sys.stderr)
    raise RuntimeError("PRIVATE_TRACEBACK")
""")
    result = mcp_runner.run_tests(tmp_path)
    assert (result["status"], result["exit_code"]) == ("failed", 1)
    assert "PRIVATE" not in repr(result)
    assert capfd.readouterr() == ("", "")


def test_environment_and_pytest_options_are_isolated(tmp_path, monkeypatch):
    for key in ("VECTOR_MASTER_KEY", "AWS_SESSION_TOKEN", "SSH_AUTH_SOCK", "PYTHONPATH"):
        monkeypatch.setenv(key, "private")
    monkeypatch.setenv("PYTEST_ADDOPTS", "--help")
    monkeypatch.setenv("PYTEST_PLUGINS", "not_an_installed_plugin")
    (tmp_path / "pytest.ini").write_text("[pytest]\naddopts = --help\n", encoding="utf-8")
    _write_test(tmp_path, """\
import os
from pathlib import Path

def test_environment():
    for name in ("VECTOR_MASTER_KEY", "AWS_SESSION_TOKEN", "SSH_AUTH_SOCK",
                 "PYTHONPATH", "PYTEST_ADDOPTS", "PYTEST_PLUGINS"):
        assert name not in os.environ
    assert os.environ["HOME"] == "/dev/null"
    Path("ran").touch()
""")
    assert mcp_runner.run_tests(tmp_path)["status"] == "passed"
    assert (tmp_path / "ran").is_file()


@pytest.mark.parametrize("hang", [False, True])
def test_process_group_is_cleaned_up_even_if_leader_finishes(tmp_path, monkeypatch, hang):
    monkeypatch.setattr(mcp_runner, "_TIMEOUT", 3.0)
    _write_test(tmp_path, f"""\
import subprocess
import sys
import time
from pathlib import Path

def test_with_child():
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
    Path("child.pid").write_text(str(child.pid))
    if {hang!r}:
        time.sleep(30)
""")
    start = time.monotonic()
    result = mcp_runner.run_tests(tmp_path)
    assert result["status"] == ("timeout" if hang else "passed")
    assert time.monotonic() - start < 8

    pid = int((tmp_path / "child.pid").read_text())
    proc_stat = Path("/proc") / str(pid) / "stat"
    deadline = time.monotonic() + 2
    while time.monotonic() < deadline:
        try:
            state = proc_stat.read_text().rsplit(") ", 1)[1].split()[0]
        except FileNotFoundError:
            return
        if state == "Z":
            return
        time.sleep(0.02)
    pytest.fail("test subprocess is still running")


def test_refuses_symlink_entry_points(tmp_path):
    outside = tmp_path / "other"
    outside.mkdir()
    (outside / "app.py").touch()
    (tmp_path / "tests").symlink_to(outside, target_is_directory=True)
    (tmp_path / "app.py").symlink_to(outside / "app.py")
    assert mcp_runner.run_tests(tmp_path)["status"] == "unavailable"
    assert mcp_runner.run_doctor(tmp_path)["status"] == "unavailable"


def test_db_doctor_uses_dev_flavor_and_hides_output(tmp_path, capfd, monkeypatch):
    monkeypatch.setenv("VECTOR_FLAVOR", "release")
    (tmp_path / "app.py").write_text("""\
import os
import sys

assert os.environ["VECTOR_FLAVOR"] == "dev"
print("PRIVATE_DOCTOR_LOG", file=sys.stderr)
raise SystemExit(7)
""", encoding="utf-8")
    result = mcp_runner.run_doctor(tmp_path)
    assert (result["status"], result["exit_code"]) == ("failed", 7)
    assert "PRIVATE" not in repr(result)
    assert capfd.readouterr() == ("", "")
