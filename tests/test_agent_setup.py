"""Exercise installed setup and hook commands in disposable projects."""

import json
import os
import subprocess
import sys
import tomllib
from pathlib import Path

import pytest
from test_dev import VECTOR

from vector2.cli import agent_config, agent_hook
from vector2.devtools.guard import store as guard_store
from vector2.devtools.scaffold.new import new_project


@pytest.fixture
def root(tmp_path):
    new_project("sample", tmp_path)
    return tmp_path / "sample"


def cli(root, *args, status=0, path=None, payload='{"toolInput":"private-marker"}'):
    env = dict(os.environ)
    env["PATH"] = path if path is not None else f"{Path(VECTOR).parent}:{env['PATH']}"
    result = subprocess.run([VECTOR, "agent", *args], cwd=root, env=env, capture_output=True,
                            text=True, input=payload, timeout=25)
    assert "private-marker" not in result.stdout + result.stderr
    assert result.returncode == status, result.stdout + result.stderr
    return result.stdout + result.stderr


def tree(root):
    return {p.relative_to(root): p.read_bytes() if p.is_file() else None for p in root.rglob("*")}


@pytest.mark.parametrize("client", ("claude", "codex", "copilot"))
@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_dry_run_and_apply(root, client):
    before = tree(root)
    preview = cli(root, "setup", client, "--dry-run")
    assert "Preview" in preview and "vector mcp --role coding --level read" in preview
    assert tree(root) == before
    assert all(path in preview for path in agent_config.paths(client))
    assert "Verified" in cli(root, "setup", client)
    written = {name: (root / name).read_bytes() for name in agent_config.paths(client)}
    if client == "codex":
        config = tomllib.loads(written[".codex/config.toml"].decode())["mcp_servers"]["vector"]
    else:
        config = json.loads(written[".mcp.json"])["mcpServers"]["vector"]
    assert config["command"] == "vector"
    assert config["args"] == ["mcp", "--role", "coding", "--level", "read"]
    assert any(f"vector agent hook {client}".encode() in value for value in written.values())
    events = guard_store.activity(root)
    assert any(e["decision"] == "DENY" and e["action"] == "unknown" for e in events)
    assert any(e["decision"] == "ALLOW" and e["action"] == "inspect_config" for e in events)
    assert cli(root, "setup", client).count("unchanged") == 3
    assert all((root / name).read_bytes() == data for name, data in written.items())
    before = tree(root)
    assert cli(root, "setup", client, "--dry-run").count("unchanged") == 3
    assert tree(root) == before
    assert json.loads(cli(root, "hook", client)) == {}
    (root / "features/hello/app.py").write_text("# A nested module is not the configured root.\n")
    (root / "bad.py").write_text("def broken(\n")
    failure = json.loads(cli(root / "features/hello", "hook", client))
    assert "G102" in str(failure)
    assert not (root / "features/hello/.vector").exists()
    assert guard_store.activity(root)[-1]["decision"] == "DENY"


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_shared_config_cannot_silently_change_permissions(root):
    args = ("--role", "performance", "--allow-tests")
    cli(root, "setup", "claude", *args)
    before = tree(root)
    cli(root, "setup", "copilot", status=1)
    assert tree(root) == before
    cli(root, "setup", "copilot", *args)
    assert (root / ".mcp.json").read_bytes() == before[Path(".mcp.json")]
    assert json.loads((root / ".mcp.json").read_text())["mcpServers"]["vector"]["args"] == [
        "mcp", "--role", "performance", "--level", "execute", "--allow-tests",
    ]


@pytest.mark.parametrize("options", [
    ("--role", "security", "--level", "write"),
    ("--role", "release", "--allow-db-doctor"),
    ("--level", "read", "--allow-tests"),
])
def test_contradictory_permissions_make_no_changes(root, options):
    before = tree(root)
    cli(root, "setup", "codex", *options, status=1)
    assert tree(root) == before


def test_conflict_and_bad_path_cannot_publish_setup(root):
    (root / ".mcp.json").write_text('{"mcpServers":{"vector":{"command":"private-marker"}}}')
    before = tree(root)
    cli(root, "setup", "claude", status=1)
    cli(root, "setup", "codex", path="/nonexistent", status=1)
    assert tree(root) == before


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_unapproved_rules_and_failed_probe_leave_client_files_untouched(root, monkeypatch):
    from vector2.cli import agent_probe
    from vector2.cli.main import main

    monkeypatch.chdir(root)
    cli(root, "setup", "codex", "--dry-run")
    (root / "vector.guard.toml").write_text('deny_tools = ["inspect_config"]\n')
    cli(root, "setup", "codex", status=1)
    guard_store.approve(root, guard_store.preview(root)["digest"])
    before = tree(root)
    def fail(*args):
        raise ValueError("private-marker")
    monkeypatch.setattr(agent_probe, "verify", fail)
    monkeypatch.setenv("PATH", str(Path(VECTOR).parent))
    assert main(["agent", "setup", "codex"]) == 1
    assert tree(root) == before


def test_setup_needs_a_project(tmp_path):
    assert "project root" in cli(tmp_path, "setup", "claude", status=1)
    assert not list(tmp_path.iterdir())


def test_codex_does_not_create_nested_instructions(root):
    (root.parent / "AGENTS.md").write_text("Parent project rules\n")
    before = tree(root)
    assert "nested" in cli(root, "setup", "codex", status=1)
    assert tree(root) == before


@pytest.mark.parametrize(("client", "tool", "args", "blocked"), [
    ("claude", "Write", {"file_path": "/project/vector.guard.toml"}, True),
    ("claude", "Edit", {"file_path": "/project/.vector/guard/state.json"}, True),
    ("claude", "Edit", {"file_path": r"C:\project\.claude\settings.json"}, True),
    ("claude", "Write", {"file_path": ".claude/settings.local.json"}, True),
    ("claude", "Write", {"file_path": "app.py", "content": "See vector.guard.toml"}, False),
    ("claude", "Bash", {"command": "vector guard approve private-marker"}, True),
    ("claude", "Bash", {"command": "vector guard \\\napprove private-marker"}, True),
    ("claude", "PowerShell", {"command": "vector mcp --approve-action=private-marker"}, True),
    ("claude", "PowerShell", {"command": "vector guard grant private-marker"}, True),
    ("claude", "Read", {"file_path": ".vector/guard/state.json"}, True),
    ("claude", "Grep", {"path": "./.vector//guard", "pattern": "private-marker"}, True),
    ("claude", "Read", {"file_path": "vector.guard.toml"}, False),
    ("codex", "apply_patch", {"command": "*** Update File: .mcp.json\n@@\n+private-marker"}, True),
    ("codex", "apply_patch", {"command": "*** Update File: app.py\n*** Move to: .codex/config.toml"}, True),
    ("codex", "apply_patch", {"command": "*** Add File: .claude/settings.local.json\n+{}"}, True),
    ("codex", "apply_patch", {"command": "*** Update File: app.py\n@@\n+See .mcp.json"}, False),
    ("codex", "Bash", {"command": "vector check"}, False),
    ("codex", "Bash", {"command": "python -m vector2.cli.main guard approve private-marker"}, True),
    ("codex", "Bash", {"command": "python -m vector2.cli.main check"}, False),
    ("copilot", "edit", {"path": ".github/hooks/vector.json"}, True),
    ("copilot", "edit", {"path": ".github/copilot/settings.json"}, True),
    ("copilot", "create", {"path": ".github/copilot/settings.local.json"}, True),
    ("copilot", "create", {"path": ".github/copilot/settings.local.json.example"}, False),
    ("copilot", "str_replace_editor", '{"path":".mcp.json","command":"replace"}', True),
    ("copilot", "str_replace_editor", '{"path":"app.py","command":"replace"}', False),
    ("copilot", "create", {"path": "settings.json"}, False),
    ("copilot", "bash", {"command": "vector mcp --approve-action private-marker"}, True),
    ("copilot", "run_in_terminal", {"command": "vector guard approve private-marker"}, True),
    ("copilot", "run_in_terminal", {"command": "vector guard grant private-marker"}, True),
    ("copilot", "send_to_terminal", {"text": "vector guard approve private-marker"}, True),
    ("copilot", "write_powershell", {"text": "vector guard `\r\napprove private-marker"}, True),
])
def test_client_pre_tool_decisions(root, client, tool, args, blocked):
    if client == "copilot":
        event = {"toolName": tool, "toolArgs": args}
    else:
        event = {"tool_name": tool, "tool_input": args}
    result = json.loads(cli(root, "hook", client, "--pre", payload=json.dumps(event)))
    if blocked:
        decision = result if client == "copilot" else result["hookSpecificOutput"]
        assert decision["permissionDecision"] == "deny"
    else:
        assert result == {}


@pytest.mark.parametrize(("tool", "args", "blocked"), [
    ("Bash", {"command": "cat .vec\\tor/guard/state.json"}, True),
    ("Bash", {"command": "echo {} > .mcp\\.json"}, True),
    ("Bash", {"command": "rm .vector/./guard/state.json"}, True),
    ("Bash", {"command": "rm .vector/tmp/../guard/state.json"}, True),
    ("Bash", {"command": "python -I -m vector2.cli.main guard approve private-marker"}, True),
    ("Bash", {"command": "vector gu\\ard approve private-marker"}, True),
    ("Bash", {"command": ["vector", "guard", "approve", "private-marker"]}, True),
    ("Bash", {"command": "script -qc 'vector agent apply 0123456789abcdef' /dev/null"}, True),
    ("Bash", {"command": "vector agent reject 0123456789abcdef"}, True),
    ("PowerShell", {"command": "vector gu`ard approve private-marker"}, True),
    ("PowerShell", {"command": "Remove-Item .vector\\guard\\state.json"}, True),
    ("apply_patch", {"command": "*** Begin Patch\n  *** Update File: .mcp.json\n+{}"}, True),
    ("Bash", {"command": "echo {}>./.mcp.json;a=b/.."}, True),
    ("Bash", {"command": "rm -r .vector/guard/.."}, True),
    ("Bash", {"command": "cat " + "/a" * 40 + "/.." * 40}, True),
    ("Bash", {"command": "vector agent list"}, False),
    ("Bash", {"command": "vector check && pytest tests"}, False),
    ("Bash", {"command": "cat C:\\work\\app.py"}, False),
])
def test_pre_hook_sees_through_shell_escapes(tool, args, blocked):
    event = {"tool_name": tool, "tool_input": args}
    assert agent_hook._denied("claude", event) is blocked


def test_pre_hook_denies_malformed_and_oversized_input(root):
    for payload in ('{"private-marker":', '"private-marker"', " " * (1024 * 1024 + 1)):
        result = json.loads(cli(root, "hook", "copilot", "--pre", payload=payload))
        assert result["permissionDecision"] == "deny"
