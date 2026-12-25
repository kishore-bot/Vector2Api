"""Exercise Guard through the installed operator and MCP commands."""

import json
import os
import subprocess
import sys

import pytest
from test_dev import VECTOR
from test_mcp_cli import session

from vector2.devtools.guard import store as guard_store
from vector2.devtools.guard.policy import Policy
from vector2.devtools.guard.guard import Guard
from vector2.devtools.scaffold.new import new_project


def operator(root, *args, status=0):
    process = subprocess.run([VECTOR, "guard", *args], cwd=root, text=True,
                             capture_output=True, timeout=15)
    assert process.returncode == status, process.stderr
    assert "private-marker" not in process.stdout + process.stderr
    return json.loads(process.stdout)


def terminal_approval(root, digest, confirmation, *, status):
    pty = pytest.importorskip("pty")
    master, terminal = pty.openpty()
    try:
        with subprocess.Popen(
            [VECTOR, "guard", "approve", digest], cwd=root,
            stdin=terminal, stdout=subprocess.PIPE, stderr=terminal,
        ) as process:
            os.write(master, confirmation)
            output, _ = process.communicate(timeout=15)
            assert process.returncode == status, output
            assert b"Type APPROVE" in os.read(master, 4096)
    finally:
        os.close(terminal)
        os.close(master)


@pytest.fixture
def project(tmp_path):
    new_project("sample", tmp_path)
    return tmp_path / "sample"


@pytest.mark.parametrize("tool", [
    "shell", "exec", "command", "run_command", "network", "http_request", "install_package",
    "pip_install", "production_database", "db_sql", "deploy", "change_guard", "change_permissions",
    "write_file", "destructive_migration", "drop_table", "git_push", "git_merge", "unknown",
    "read_secret", "approve", "set_role", "private-marker", "CREATE_UNIT", "run_tests ",
])
@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_mandatory_denials_even_at_maximum_access(tmp_path, tool):
    guard = Guard(tmp_path, Policy("coding", "write", True, True))
    assert guard.pre(tool, {"command": "private-marker"})["decision"] == "DENY"
    event, = guard_store.activity(tmp_path)
    assert event["action"] == "unknown" and event["decision"] == "DENY"
    assert "private-marker" not in str(event)


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_no_client_approval_and_one_use_operator_grant(project):
    candidate = project / "vector.guard.toml"
    candidate.write_text('review_tools = ["create_unit"]\ndeny_tools = ["inspect_config"]\n')
    assert operator(project, "live", status=1)["decision"] == "DENY"
    digest = operator(project, "preview")["digest"]
    redirected = subprocess.run([VECTOR, "guard", "approve", digest], cwd=project, text=True,
                                input="APPROVE\n", capture_output=True, timeout=15)
    assert redirected.returncode == 1
    assert "interactive terminal" in redirected.stderr
    assert json.loads(redirected.stdout)["decision"] == "DENY"
    terminal_approval(project, digest, b"yes\n", status=1)
    assert operator(project, "live", status=1)["decision"] == "DENY"
    terminal_approval(project, digest, b"APPROVE\n", status=0)
    pre = ("pre", "create_unit", "--name", "shipping", "--level", "write")
    grant = operator(project, *pre, status=2)
    assert grant["decision"] == "ASK"
    action = ("create_unit", {"name": "shipping"})
    flags = ["--level", "write", "--approve-action", grant["approval"]]
    tools, results = session(project, flags, [
        ("inspect_config", {}), ("create_unit", {"name": "billing"}),
        ("create_unit", {"name": "shipping", "approval": grant["approval"]}), action, action,
    ])
    assert "inspect_config" not in tools
    assert results[0]["result"]["isError"]
    assert "ASK" in str(results[1]) and results[2]["error"]["code"] == -32602
    assert results[3]["result"]["structuredContent"]["status"] == "created"
    assert "ASK" in str(results[4])
    assert (project / "features/shipping/unit.py").exists()
    assert not (project / "features/billing").exists()
    events = operator(project, "activity")["events"]
    assert any(event["stage"] == "live" and event["decision"] == "ALLOW" for event in events)
    assert "shipping" not in str(events)


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_changed_sources_invalidate_review_and_rules_fail_closed(project):
    path = project / "vector.guard.toml"
    path.write_text('review_tools = ["create_unit"]')
    guard_store.approve(project, guard_store.preview(project)["digest"])
    policy = Policy(level="write")
    request = ("create_unit", {"name": "next_unit"})
    grant = Guard(project, policy).pre(*request)["approval"]
    guard = Guard(project, policy, grant)
    (project / "changed.py").write_text("# new source\n")
    assert guard.pre(*request)["decision"] == "ASK"
    path.write_text('deny_tools = []')
    assert guard.pre(*request)["decision"] == "DENY"
    assert not guard.visible("create_unit")


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_live_and_task_gates(project):
    assert operator(project, "live")["decision"] == "ALLOW"
    assert operator(project, "task")["decision"] == "ALLOW"
    (project / "tests/test_failure.py").write_text("def test_failure(): assert False, 'private-marker'\n")
    assert "G006" in operator(project, "task", status=1)["codes"]
    (project / "vector.guard.toml").write_text('forbidden_imports = ["subprocess"]')
    guard_store.approve(project, guard_store.preview(project)["digest"])
    (project / "bad.py").write_text("import subprocess as hidden\n")
    assert "G107" in operator(project, "live", status=1)["codes"]
    _, blocked = session(project, ["--level", "write"], [("create_unit", {"name": "reports"})])
    assert "G107" in str(blocked)
    assert not (project / "features/reports").exists()


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_reviewed_task_and_protected_test_policy(project):
    rules = project / "vector.guard.toml"
    rules.write_text('review_tools = ["run_tests"]')
    guard_store.approve(project, guard_store.preview(project)["digest"])
    ask = operator(project, "task", status=2)
    assert operator(project, "task", "--approve-action", ask["approval"])["decision"] == "ALLOW"
    rules.write_text('deny_tools = ["run_tests"]')
    guard_store.approve(project, guard_store.preview(project)["digest"])
    assert operator(project, "task", "--approve-action", ask["approval"], status=1)["decision"] == "DENY"


@pytest.mark.skipif(sys.platform == "linux", reason="Checks the refusal where Guard cannot run")
def test_mcp_refuses_to_start_without_guard(project):
    result = subprocess.run([VECTOR, "mcp", "--level", "write"], cwd=project, input="",
                            capture_output=True, text=True, timeout=30)
    assert result.returncode == 1
    assert "vector mcp needs Linux" in result.stderr
    assert not (project / ".vector/guard").exists()


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_untrusted_storage_fails_before_write(project):
    (project / ".vector").symlink_to(project / "features", target_is_directory=True)
    _, replies = session(project, ["--level", "write"], [("create_unit", {"name": "shipping"})])
    assert "error" in replies[0]
    assert not (project / "features/shipping").exists()
    assert not (project / "features/guard").exists()


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_overlapping_module_names_refuse_live_check(project):
    (project / "model.py").write_text("import subprocess\n")
    (project / "model").mkdir()
    (project / "model/__init__.py").write_text("")
    assert "G108" in Guard(project, Policy()).check("live")["codes"]


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_task_refuses_migrations_changed_during_tests(project, monkeypatch):
    def changed(root):
        (root / "migrations").mkdir()
        (root / "migrations/0001_change.json").write_text("{}")
        return {"status": "passed"}

    monkeypatch.setattr("vector2.devtools.mcp.runner.run_isolated_tests", changed)
    assert Guard(project, Policy(allow_tests=True)).check("task")["codes"] == ["G008"]
