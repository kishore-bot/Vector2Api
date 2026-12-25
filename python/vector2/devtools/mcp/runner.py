"""Bounded subprocesses for opt-in MCP tools on trusted Linux projects."""

import os
import select
import signal
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable
from pathlib import Path
from typing import BinaryIO

from vector2.core import osfs
from vector2.devtools.mcp.project import _ProjectFiles

_TIMEOUT = 30.0
_JAIL_MB = 256
_JAIL_LIMITS = (("RLIMIT_CPU", 60), ("RLIMIT_AS", 4 << 30), ("RLIMIT_NOFILE", 512), ("RLIMIT_FSIZE", 64 << 20))
_REAP_TIMEOUT = 1.0
_ENV = {
    "PATH": "/usr/bin:/bin",
    "LANG": "C.UTF-8",
    "HOME": "/dev/null",
    "PYTEST_DISABLE_PLUGIN_AUTOLOAD": "1",
}
_PYTEST_UNAVAILABLE = 6
_PYTEST_OPTIONS = (
    "-q", "-s", "-p", "no:cacheprovider", "-o", "addopts=", "--rootdir=.", "--confcutdir=.", "tests",
)
_PYTEST = f"""\
import sys

try:
    import pytest
except ModuleNotFoundError:
    raise SystemExit({_PYTEST_UNAVAILABLE})

sys.path.insert(0, "")
raise SystemExit(pytest.main(sys.argv[1:]))
"""


_TIMED_OUT = {"status": "timeout", "exit_code": None, "message": "The command exceeded its time limit. Run it locally."}
_NOT_STARTED = 127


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
            return _snapshot_tests(stage)
    except (OSError, ValueError):
        return _result("unavailable", None, "Check project and temporary directory permissions.")


def run_tests(root: Path) -> dict:
    """Run the trusted project's tests/ and return only a status and exit code."""
    if not _local_entry(root, "tests", directory=True):
        return _result("unavailable", None, "Create a regular tests/ directory in the project.")
    status, code = _run(root, ("-c", _PYTEST, *_PYTEST_OPTIONS))
    return status if status is not None else _tested(code)


def _snapshot_tests(stage: Path) -> dict:
    """Runs the tests of a private copy without network and without the files of this computer."""
    if not _local_entry(stage, "tests", directory=True):
        return _result("unavailable", None, "Create a regular tests/ directory in the project.")
    isolated, status, code = _run_jailed(stage)
    if not isolated:
        status, code = _run(stage, ("-c", _PYTEST, *_PYTEST_OPTIONS))
    result = status if status is not None else _tested(code)
    if result["status"] == "passed":
        result["message"] = "Tests passed on the Python source snapshot."
    if not isolated and code is not None:
        result["message"] += (" They ran without isolation, because this system refuses user namespaces: the tests "
                              "could read your files and use the network.")
    return result


def _tested(code: int) -> dict:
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
    if _finished(process, time.monotonic() + _TIMEOUT):
        return None, process.returncode
    return _TIMED_OUT.copy(), None


def _finished(process: subprocess.Popen, deadline: float, kill: Callable[[], None] | None = None) -> bool:
    """Waits until the deadline, then ends everything that is left. False when time was up."""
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
        if kill is not None:
            kill()
        try:
            osfs.kill_group(process)
        except ProcessLookupError:
            pass
        try:
            process.wait(timeout=_REAP_TIMEOUT)
        except subprocess.TimeoutExpired:
            timed_out = True
    return not timed_out


def _run_jailed(stage: Path) -> tuple[bool, dict | None, int | None]:
    """Runs pytest on a copy of `stage` in the sandbox of `vector2.runtime.sandbox`.

    The first value is False only when Linux refused the namespaces. No code of the project ran then."""
    if sys.platform != "linux":
        return False, None, None
    from vector2.runtime import sandbox

    refused = _result("unavailable", None, "The isolated test run could not start. Run the tests locally.")
    deadline = time.monotonic() + _TIMEOUT
    with tempfile.TemporaryDirectory(prefix="vector-jail-") as scratch:
        project = sandbox.Project(str(stage), _packages(), _JAIL_MB, _JAIL_LIMITS)
        read_end, write_end = os.pipe()
        with open(read_end, "rb", buffering=0) as report:
            try:
                process = subprocess.Popen(
                    sandbox.launch(scratch, write_end, _ENV | {"TMPDIR": str(Path(scratch).parent)}, _PYTEST,
                                   project=project, arguments=_PYTEST_OPTIONS),
                    cwd=scratch, env=_ENV, pass_fds=(write_end,), start_new_session=True,
                    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                )
            except OSError:
                return True, refused, None
            finally:
                os.close(write_end)
            said = _read_report(report, deadline)
        started, pidfd = sandbox.isolated_child(said, process.pid)

        def kill() -> None:
            if pidfd is not None:
                try:
                    signal.pidfd_send_signal(pidfd, signal.SIGKILL)
                except ProcessLookupError:
                    pass

        try:
            in_time = _finished(process, deadline if started else 0.0, kill)
        finally:
            if pidfd is not None:
                os.close(pidfd)
        if not started:
            return b"N" in said, refused, None
        if not in_time:
            return True, _TIMED_OUT.copy(), None
        if process.returncode == _NOT_STARTED:
            return True, refused, None
        return True, None, process.returncode


def _read_report(report: BinaryIO, deadline: float) -> bytes:
    """What the launcher says until the tests start or it gives up."""
    said = b""
    while select.select([report], [], [], max(0.0, deadline - time.monotonic()))[0]:
        part = report.read(64)
        if not part:
            break
        said += part
    return said


def _packages() -> tuple[str, ...]:
    """The folders Python imports from, without the project, the home folder or a folder above them."""
    import vector2

    private = [Path.cwd().resolve(), Path.home().resolve()]
    found = [sys.prefix, sys.base_prefix, str(Path(vector2.__file__).parent)]
    for entry in sys.path:
        folder = Path(entry or ".").resolve()
        if folder.is_dir() and not any(one.is_relative_to(folder) for one in private):
            found.append(str(folder))
    return tuple(dict.fromkeys(found))
