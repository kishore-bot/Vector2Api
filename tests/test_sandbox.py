"""Sandbox runner: output, timeout, output cap, empty environment, memory limit and the Windows fail-closed rule.

POSIX-only limit checks are skipped on Windows. The Windows rule (no rlimits, so fail closed
unless allow_weak) is checked on every platform. No network or filesystem isolation is tested
here, because the runner does not provide it.
"""

import asyncio
import os
import sys

import pytest

from vector2.ai import sandbox
from vector2.core.errors import Invalid, Unavailable


POSIX = os.name == "posix"


def run(code, **options):
    options.setdefault("allow_weak", True)
    return asyncio.run(sandbox.run_python(code, **options))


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
        asyncio.run(sandbox.run_python("print(1)"))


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
