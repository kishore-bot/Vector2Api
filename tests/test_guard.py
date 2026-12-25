"""Exercise Guard through the installed operator and MCP commands."""

import io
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
from vector2.devtools.mcp.protocol import serve
from vector2.devtools.scaffold.new import new_project


def operator(root, *args, status=0):
    process = subprocess.run([VECTOR, "guard", *args], cwd=root, text=True,
                             capture_output=True, timeout=15)
    assert process.returncode == status, process.stderr
    assert "private-marker" not in process.stdout + process.stderr
    return json.loads(process.stdout)


def terminal_approval(root, digest, confirmation, *, status, stage="approve"):
    pty = pytest.importorskip("pty")
    master, terminal = pty.openpty()
    try:
        with subprocess.Popen(
            [VECTOR, "guard", stage, digest], cwd=root,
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
    ask = operator(project, *pre, status=2)
    assert ask["decision"] == "ASK" and "approval" not in ask
    action = ask["action"]
    # Naming the action grants nothing: the removed flags refuse it, and a pipe is not a terminal.
    for flags in (["mcp", "--level", "write", "--approve-action", action], ["guard", "task", "--approve-action", action]):
        refused = subprocess.run([VECTOR, *flags], cwd=project, input="", text=True, capture_output=True, timeout=15)
        assert refused.returncode == 1 and "vector guard grant" in refused.stderr
        assert action not in refused.stdout + refused.stderr
    assert operator(project, *pre, status=2)["decision"] == "ASK"
    piped = subprocess.run([VECTOR, "guard", "grant", action], cwd=project, text=True,
                           input="APPROVE\n", capture_output=True, timeout=15)
    assert piped.returncode == 1 and "interactive terminal" in piped.stderr
    assert json.loads(piped.stdout)["decision"] == "DENY"
    assert operator(project, *pre, status=2)["decision"] == "ASK"
    terminal_approval(project, action, b"APPROVE\n", status=0, stage="grant")
    tools, results = session(project, ["--level", "write"], [
        ("inspect_config", {}), ("create_unit", {"name": "billing"}), ("create_unit", {"name": "shipping"}),
    ])
    assert "inspect_config" not in tools
    assert results[0]["result"]["isError"]
    assert "ASK" in str(results[1]) and "approval" not in str(results[1])
    assert results[2]["result"]["structuredContent"]["status"] == "created"
    assert (project / "features/shipping/unit.py").exists()
    assert not (project / "features/billing").exists()
    events = operator(project, "activity")["events"]
    assert any(event["stage"] == "live" and event["decision"] == "ALLOW" for event in events)
    assert any(event["action"] == "grant_used" for event in events)
    assert "shipping" not in str(events)


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_changed_sources_invalidate_review_and_rules_fail_closed(project):
    path = project / "vector.guard.toml"
    path.write_text('review_tools = ["create_unit"]')
    guard_store.approve(project, guard_store.preview(project)["digest"])
    policy = Policy(level="write")
    request = ("create_unit", {"name": "next_unit"})
    guard = Guard(project, policy)
    action = guard.pre(*request)["action"]
    guard_store.grant(project, action)
    (project / "changed.py").write_text("# new source\n")
    assert guard.pre(*request)["decision"] == "ASK"
    path.write_text('deny_tools = []')
    assert guard.pre(*request)["decision"] == "DENY"
    assert not guard.visible("create_unit")


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_grant_is_single_use_bound_and_short_lived(project, monkeypatch):
    (project / "vector.guard.toml").write_text('review_tools = ["create_unit"]')
    guard_store.approve(project, guard_store.preview(project)["digest"])
    policy = Policy(level="write")
    request = ("create_unit", {"name": "orders"})
    guard = Guard(project, policy)
    action = guard.pre(*request)["action"]
    assert guard.pre("create_unit", {"name": "billing"})["decision"] == "ASK"
    guard_store.grant(project, action)
    assert guard.pre(*request)["decision"] == "ALLOW"
    assert guard.pre(*request)["decision"] == "ASK"
    guard_store.grant(project, action)
    later = guard_store._now() + guard_store._GRANT_SECONDS + 1
    monkeypatch.setattr(guard_store, "_now", lambda: later)
    assert guard.pre(*request)["decision"] == "ASK"
    with pytest.raises(ValueError):
        guard_store.grant(project, "0" * 64)


def app_calls(root, policy, app, calls):
    """Run the app operations through the MCP protocol with the same Guard as `vector mcp`."""
    messages = [
        {"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}},
    ]
    messages += [{"jsonrpc": "2.0", "id": i, "method": "tools/call", "params": {"name": name, "arguments": args}}
                 for i, (name, args) in enumerate(calls, 1)]
    sink = io.BytesIO()
    serve(io.BytesIO("".join(json.dumps(item) + "\n" for item in messages).encode()), sink, [],
          lambda name, arguments: {}, lambda name: {}, policy=policy, guard=Guard(root, policy), app_tools=app)
    replies = [json.loads(line) for line in sink.getvalue().splitlines()][1:]
    return [json.loads(reply["result"]["content"][0]["text"]) for reply in replies]


class FakeApp:
    """Stands in for the operations of the app: a read and a write."""

    def __init__(self):
        self.calls = []

    def visible(self, name):
        return name in {"app.orders_list", "app.orders_refund"}

    def reads(self, name):
        return name == "app.orders_list"

    def call(self, name, fields):
        self.calls.append(name)
        return {"value": 1}


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_app_writes_pass_the_same_guard_steps(project):
    app = FakeApp()
    policy = Policy(level="write")
    assert app_calls(project, policy, app, [("app.orders_list", {})]) == [{"value": 1}]
    (project / "bad.py").write_text("x = 1   \n")
    (refused,) = app_calls(project, policy, app, [("app.orders_refund", {})])
    assert refused["isError"] and refused["code"] == "E_FORBIDDEN" and refused["codes"] == ["G005"]
    assert app.calls == ["app.orders_list"]
    (project / "bad.py").unlink()
    assert app_calls(project, policy, app, [("app.orders_refund", {})]) == [{"value": 1}]
    assert any(event["action"] == "call_operation" and event["decision"] == "ALLOW"
               for event in guard_store.activity(project))
    (project / "vector.guard.toml").write_text('review_tools = ["call_operation"]')
    guard_store.approve(project, guard_store.preview(project)["digest"])
    (ask,) = app_calls(project, policy, app, [("app.orders_refund", {})])
    assert ask["code"] == "E_APPROVAL" and ask["decision"] == "ASK" and "approval" not in ask
    assert app.calls == ["app.orders_list", "app.orders_refund"]
    terminal_approval(project, ask["action"], b"APPROVE\n", status=0, stage="grant")
    assert app_calls(project, policy, app, [("app.orders_refund", {})]) == [{"value": 1}]
    assert app.calls[-1] == "app.orders_refund"
    # A client cannot reach the app's review by sending the app's name as its own tool.
    client = {"operation": "app.orders_refund", "fields": {}}
    assert Guard(project, policy).pre("call_operation", client)["codes"] == ["G001"]
    assert guard_store.activity(project)[-1]["action"] == "unknown"


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_a_long_action_says_that_a_part_is_not_shown(project):
    for number in range(guard_store._PENDING_LIMIT + 1):
        guard_store.review(project, f"{number:064x}", "call_operation", {"text": '\\"' * 5000})
    waiting = guard_store.pending(project)  # the file with the longest actions can still be read
    assert len(waiting) == guard_store._PENDING_LIMIT
    assert waiting[-1]["arguments"].endswith("MORE CHARACTERS THAT ARE NOT SHOWN")


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_refused_calls_do_not_push_out_approvals(project):
    (project / "vector.guard.toml").write_text('deny_tools = []')
    guard_store.approve(project, guard_store.preview(project)["digest"])
    for _ in range(200):
        assert Guard(project, Policy()).pre("unknown", {})["decision"] == "DENY"
    assert any(event["action"] == "approve" for event in guard_store.activity(project))


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_state_from_an_older_guard_is_still_read(project):
    (project / "vector.guard.toml").write_text('deny_tools = []')
    guard_store.approve(project, guard_store.preview(project)["digest"])
    state = project / ".vector/guard/state.json"
    old = json.loads(state.read_text())
    state.write_text(json.dumps({"digest": old["digest"], "events": old["events"] + old.get("ledger", [])}))
    assert any(event["action"] == "approve" for event in guard_store.activity(project))
    assert guard_store.rules(project)["digest"] == old["digest"]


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
    terminal_approval(project, ask["action"], b"APPROVE\n", status=0, stage="grant")
    assert operator(project, "task")["decision"] == "ALLOW"
    rules.write_text('deny_tools = ["run_tests"]')
    guard_store.approve(project, guard_store.preview(project)["digest"])
    assert operator(project, "task", status=1)["decision"] == "DENY"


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
