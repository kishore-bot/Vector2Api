"""Bounded subprocesses for opt-in MCP tools on trusted Linux projects."""

import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from vector2.core import osfs
from vector2.cli.mcp_project import _ProjectFiles

_TIMEOUT = 30.0
_REAP_TIMEOUT = 1.0
_ENV = {
    "PATH": "/usr/bin:/bin",
    "LANG": "C.UTF-8",
    "HOME": "/dev/null",
    "PYTEST_DISABLE_PLUGIN_AUTOLOAD": "1",
}
_PYTEST_UNAVAILABLE = 6
_PYTEST = f"""\
import sys

try:
    import pytest
except ModuleNotFoundError:
    raise SystemExit({_PYTEST_UNAVAILABLE})

sys.path.insert(0, "")
raise SystemExit(pytest.main(sys.argv[1:]))
"""


def run_isolated_tests(root: Path) -> dict:
    """Execute only a bounded Python source snapshot, never the live project tree."""
    try:
        with tempfile.TemporaryDirectory(prefix="vector-tests-") as folder:
            stage = Path(folder)
            sources = _ProjectFiles(root)
            for relative, data in sources:
                target = stage / relative
                target.parent.mkdir(parents=True, exist_ok=True)
                with target.open("xb") as stream:
                    stream.write(data)
            if sources.skipped:
                return _result("unavailable", None, "Check for filtered tests, links or oversized sources. Run locally.")
            result = run_tests(stage)
            if result["status"] == "passed":
                result["message"] = "Tests passed on the Python source snapshot."
            return result
    except (OSError, ValueError):
        return _result("unavailable", None, "Check project and temporary directory permissions.")


def run_tests(root: Path) -> dict:
    """Run the trusted project's tests/ and return only a status and exit code."""
    if not _local_entry(root, "tests", directory=True):
        return _result("unavailable", None, "Create a regular tests/ directory in the project.")
    status, code = _run(root, (
        "-c", _PYTEST, "-q", "-s", "-p", "no:cacheprovider", "-o", "addopts=",
        "--rootdir=.", "--confcutdir=.", "tests",
    ))
    if status is not None:
        return status
    if code == 0:
        return _result("passed", code, "Project tests passed.")
    if code == 5:
        return _result("no_tests", code, "Add a test under tests/.")
    if code == _PYTEST_UNAVAILABLE:
        return _result("unavailable", code, "Install pytest in the Python environment running Vector.")
    return _result("failed", code, "Run python -m pytest tests locally to see the failure.")


def run_doctor(root: Path) -> dict:
    """Run the trusted app's dev database diagnostic and return its exit status."""
    if not _local_entry(root, "app.py"):
        return _result("unavailable", None, "Create a regular app.py file in the project.")
    status, code = _run(root, (
        "-m", "vector2.cli.main", "db", "doctor", "--app", "app.py", "--flavor", "dev",
    ))
    if status is not None:
        return status
    if code == 0:
        return _result("completed", code, "Development database diagnostic completed.")
    return _result("failed", code, "Run vector db doctor --flavor dev locally to see the failure.")


def _local_entry(root: Path, name: str, *, directory: bool = False) -> bool:
    entry = root / name
    return not entry.is_symlink() and (entry.is_dir() if directory else entry.is_file())


def _result(status: str, code: int | None, message: str) -> dict:
    return {"status": status, "exit_code": code, "message": message}


def _run(root: Path, arguments: tuple[str, ...]) -> tuple[dict | None, int | None]:
    if sys.platform != "linux":
        return _result("unavailable", None, "Run this tool on Linux."), None
    try:
        process = subprocess.Popen(
            (sys.executable, "-I", "-B", *arguments),
            cwd=root,
            env=_ENV,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
    except OSError:
        return _result("unavailable", None, "Check the project folder and Vector's Python installation."), None
    deadline = time.monotonic() + _TIMEOUT
    timed_out = False
    try:
        # Keep the leader's PID reserved until its group has been signalled.
        while os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOWAIT | os.WNOHANG) is None:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                timed_out = True
                break
            time.sleep(min(0.05, remaining))
    finally:
        try:
            osfs.kill_group(process)
        except ProcessLookupError:
            pass
        try:
            process.wait(timeout=_REAP_TIMEOUT)
        except subprocess.TimeoutExpired:
            timed_out = True
    if timed_out:
        return _result("timeout", None, "The command exceeded its time limit. Run it locally."), None
    return None, process.returncode
