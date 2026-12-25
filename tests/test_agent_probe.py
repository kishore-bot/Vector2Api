"""Exercise agent setup verification against Vector's installed MCP CLI."""

import sys

import pytest

from vector2.cli import agent_probe
from vector2.devtools.guard import store as guard_store


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_read_probe_verifies_permissions_without_importing_project(tmp_path, monkeypatch):
    (tmp_path / "app.py").write_text("from pathlib import Path\nPath('executed').touch()\n")
    shadow = tmp_path / "vector2"
    shadow.mkdir()
    (shadow / "__init__.py").write_text("raise RuntimeError('project package was imported')\n")
    monkeypatch.setenv("PYTHONPATH", str(tmp_path))

    agent_probe.verify(tmp_path, ["mcp", "--role", "coding", "--level", "read"])

    events = guard_store.activity(tmp_path)
    assert {(event["action"], event["decision"], tuple(event["codes"])) for event in events} == {
        ("unknown", "DENY", ("G001",)),
        ("check_database", "DENY", ("G001",)),
        ("create_unit", "DENY", ("G001",)),
        ("propose_change", "DENY", ("G001",)),
        ("run_tests", "DENY", ("G001",)),
        ("inspect_config", "ALLOW", ()),
    }
    assert not (tmp_path / "executed").exists()


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_write_probe_checks_guard_denial_and_does_not_use_runner_permissions(tmp_path):
    (tmp_path / "vector.guard.toml").write_text('deny_tools = ["create_unit", "inspect_config"]\n')
    guard_store.approve(tmp_path, guard_store.preview(tmp_path)["digest"])

    agent_probe.verify(tmp_path, ["mcp", "--role", "coding", "--level", "write",
                                  "--allow-tests", "--allow-db-doctor"])

    events = guard_store.activity(tmp_path)
    assert [(event["action"], event["decision"]) for event in events[1:]] == [
        ("unknown", "DENY"), ("create_unit", "DENY"), ("inspect_config", "DENY"),
        ("project_map", "ALLOW"), ("project_map", "ALLOW"),
    ]
    assert not (tmp_path / "features").exists()


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_probe_rejects_permission_regression_with_redacted_error(tmp_path, monkeypatch):
    exchange = agent_probe._exchange

    def incorrect_response(root, args, requests):
        responses = exchange(root, args, requests)
        responses[2] = {"jsonrpc": "2.0", "id": 2, "result": {"private-marker": "dispatched"}}
        return responses

    monkeypatch.setattr(agent_probe, "_exchange", incorrect_response)
    with pytest.raises(ValueError, match="Vector MCP verification failed") as error:
        agent_probe.verify(tmp_path, ["mcp", "--role", "coding", "--level", "read"])
    assert "private-marker" not in str(error.value)


def test_probe_refuses_unexpected_launcher_flags(tmp_path):
    with pytest.raises(ValueError, match="Use only the Vector MCP role"):
        agent_probe.verify(tmp_path, ["mcp", "--role", "coding", "--level", "write",
                                      "--approve-action", "private-marker"])
    assert not (tmp_path / ".vector").exists()


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_probe_detects_broken_installed_launcher(tmp_path, monkeypatch):
    monkeypatch.setattr(agent_probe.sys, "executable", str(tmp_path / "python"))
    with pytest.raises(ValueError, match="verification failed"):
        agent_probe.verify(tmp_path, ["mcp", "--role", "coding", "--level", "read"])


@pytest.mark.parametrize("script", [
    "import time; time.sleep(60)",
    "import sys; sys.stdout.buffer.write(b'x' * 65536)",
])
@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_probe_bounds_process_time_and_output(tmp_path, monkeypatch, script):
    popen = agent_probe.subprocess.Popen
    children = []

    def child(command, **kwargs):
        process = popen([sys.executable, "-I", "-c", script], **kwargs)
        children.append(process)
        return process

    monkeypatch.setattr(agent_probe.subprocess, "Popen", child)
    monkeypatch.setattr(agent_probe, "_TIMEOUT", 0.5)
    monkeypatch.setattr(agent_probe, "_OUTPUT_LIMIT", 1024)
    with pytest.raises(ValueError, match="Vector MCP verification failed"):
        agent_probe.verify(tmp_path, ["mcp", "--role", "coding", "--level", "read"])
    assert children[0].poll() is not None
