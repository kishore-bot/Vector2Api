"""Sandbox runner: output, timeout, output cap, empty environment, memory limit, isolation and fail-closed rules.

POSIX-only limit checks are skipped on Windows. The fail-closed rules (no isolation, so refuse
unless allow_weak) are checked on every platform. The isolation checks run where Linux lets an
unprivileged process create namespaces, and are skipped elsewhere.
"""

import asyncio
import os
import socket
import sys
import time
import uuid

import pytest

from vector2.runtime import sandbox
from vector2.core.errors import Invalid, Unavailable
from vector2.core.osfs import selector_loop_factory


POSIX = os.name == "posix"


def run(code, **options):
    options.setdefault("allow_weak", True)
    # Windows: the default (proactor) loop, the one that starts subprocesses.
    factory = None if sys.platform == "win32" else selector_loop_factory()
    return asyncio.run(sandbox.run_python(code, **options), loop_factory=factory)


def test_snippet_output_and_exit_code():
    outcome = run("print('hello sandbox')")
    assert outcome.ok and outcome.returncode == 0
    assert outcome.stdout.strip() == b"hello sandbox"
    failed = run("raise SystemExit(3)")
    assert not failed.ok and failed.returncode == 3


def test_bad_input_is_refused_before_running():
    with pytest.raises(Invalid):
        run("print(1)\x00")
    with pytest.raises(Invalid):
        run("print(1)", timeout=0)
    with pytest.raises(Invalid):
        run("print(1)", memory_mb=4)
    with pytest.raises(Invalid):
        run("print(1)", output_bytes=0)


def test_windows_fails_closed_without_allow_weak(monkeypatch):
    monkeypatch.setattr(sandbox, "_POSIX", False)
    with pytest.raises(Unavailable):
        asyncio.run(sandbox.run_python("print(1)"), loop_factory=selector_loop_factory())


def test_timeout_kills_a_busy_loop():
    outcome = run("while True:\n    pass", timeout=1.0)
    assert outcome.timed_out and not outcome.ok


def test_output_cap_truncates_and_stops_the_process():
    outcome = run("print('x' * 500000)\nimport time\ntime.sleep(5)", timeout=5.0, output_bytes=1000)
    assert outcome.truncated and not outcome.ok
    assert len(outcome.stdout) <= 1000


def test_secrets_in_the_parent_environment_are_not_inherited(monkeypatch):
    monkeypatch.setenv("VECTOR_TEST_SECRET_TOKEN", "do-not-leak")
    outcome = run("import os\nprint(sorted(os.environ))")
    assert b"VECTOR_TEST_SECRET_TOKEN" not in outcome.stdout
    assert b"do-not-leak" not in outcome.stdout


def test_runs_in_a_fresh_working_folder():
    outcome = run("import os\nprint(os.getcwd())")
    assert outcome.ok
    assert b"vector2-sandbox-" in outcome.stdout


@pytest.mark.skipif(not POSIX, reason="rlimits exist on POSIX only")
def test_memory_limit_stops_a_large_allocation():
    outcome = run("x = bytearray(512 * 1024 * 1024)\nprint(len(x))", memory_mb=64)
    assert not outcome.ok


@pytest.mark.skipif(not POSIX, reason="rlimits exist on POSIX only")
def test_posix_limits_are_reported():
    outcome = run("print('ok')", memory_mb=64, cpu_seconds=2)
    assert "64 MiB memory" in outcome.limits and "2s CPU" in outcome.limits


def test_interpreter_is_isolated_mode():
    assert sys.executable
    outcome = run("import sys\nprint(sys.flags.isolated, sys.flags.no_site)")
    assert outcome.stdout.split() == [b"1", b"1"]


def strict(code, **options):
    """Run without allow_weak: isolated, or refused."""
    try:
        return asyncio.run(sandbox.run_python(code, **options), loop_factory=selector_loop_factory())
    except Unavailable:
        pytest.skip("this host does not allow the sandbox namespaces")


def test_without_isolation_a_run_is_refused_unless_weak_is_allowed(monkeypatch):
    monkeypatch.setattr(sandbox, "_ISOLATION", False)
    with pytest.raises(Unavailable, match="isolat"):
        asyncio.run(sandbox.run_python("print(1)"), loop_factory=selector_loop_factory())
    weak = run("print(1)")
    assert weak.ok and not weak.isolated and "no network isolation" in weak.limits


@pytest.mark.skipif(sys.platform != "linux", reason="namespaces exist on Linux only")
def test_isolated_code_reaches_no_network_no_host_files_and_no_host_processes(tmp_path):
    private = tmp_path / "private.txt"
    private.write_text("host secret")
    escape = f"/usr/vector2-sandbox-{uuid.uuid4().hex}"
    with socket.create_server(("127.0.0.1", 0)) as listener:
        port = listener.getsockname()[1]
        code = f"""
import os, socket
def tried(action):
    try:
        action()
        return "reached"
    except OSError:
        return "blocked"
def connect():
    with socket.create_connection(("127.0.0.1", {port}), timeout=2):
        pass
def read():
    open({str(private)!r}).read()
def write():
    open({escape!r}, "w").close()
print(tried(connect), tried(read), tried(write), tried(lambda: os.kill({os.getpid()}, 0)), os.getuid() != 0)
"""
        try:
            outcome = strict(code)
        finally:
            escaped = os.path.exists(escape)
            if escaped:
                os.unlink(escape)
    assert outcome.isolated and not escaped, outcome
    assert outcome.stdout.split() == [b"blocked", b"blocked", b"blocked", b"blocked", b"True"], outcome
    assert "no network" in outcome.limits


@pytest.mark.skipif(sys.platform != "linux", reason="namespaces exist on Linux only")
def test_isolated_scratch_space_is_capped_and_private():
    outcome = strict("open('big', 'wb').write(b'x' * (8 << 20))\nprint('ok')")
    assert outcome.ok and outcome.isolated
    full = strict("for i in range(8):\n    open(f'f{i}', 'wb').write(b'x' * (15 << 20))")
    assert not full.ok and b"No space left" in full.stderr, full
    outcome = strict("import os\nprint(os.path.exists('/proc/self'), os.path.exists('/etc/passwd'))")
    assert outcome.stdout.split() == [b"False", b"False"], outcome


def running(token):
    """Host processes whose command line holds the token."""
    found = []
    for entry in os.listdir("/proc"):
        try:
            with open(f"/proc/{entry}/cmdline", "rb") as stream:
                if token.encode() in stream.read():
                    found.append(entry)
        except OSError:
            pass
    return found


@pytest.mark.skipif(sys.platform != "linux", reason="namespaces exist on Linux only")
def test_isolated_code_that_leaves_the_process_group_still_ends_at_the_timeout():
    token = uuid.uuid4().hex
    started = time.monotonic()
    outcome = strict(f"# {token}\nimport os, time\nos.setsid()\ntime.sleep(60)", timeout=1.0)
    assert time.monotonic() - started < 15
    assert outcome.timed_out and outcome.isolated
    assert running(token) == []


@pytest.mark.skipif(sys.platform != "linux", reason="namespaces exist on Linux only")
def test_isolated_code_cannot_change_host_devices():
    code = """
import os
open("/dev/null", "w").write("x")
try:
    os.chmod("/dev/null", 0o666)
    print("changed")
except OSError:
    print("blocked")
"""
    outcome = strict(code)
    assert outcome.ok and outcome.isolated and outcome.stdout.split() == [b"blocked"], outcome


def test_the_documented_module_still_has_the_same_names():
    from vector2.ai import sandbox as documented

    assert {"run_python", "Outcome"} <= set(documented.__all__)
    assert all(getattr(documented, name) is getattr(sandbox, name) for name in documented.__all__)
