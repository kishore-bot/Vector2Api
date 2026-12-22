"""Check the project files rendered for each supported agent client."""

import json
import tomllib

import pytest

from vector2.cli.agent_config import paths, render


@pytest.mark.parametrize(
    ("client", "files", "event", "matcher"),
    [
        ("claude", (".mcp.json", ".claude/settings.json", "CLAUDE.md"), "PostToolUse", "Edit|Write|MultiEdit"),
        ("codex", (".codex/config.toml", ".codex/hooks.json", "AGENTS.md"), "PostToolUse", "^apply_patch$"),
        ("copilot", (".mcp.json", ".github/hooks/vector.json", ".github/copilot-instructions.md"), "postToolUse", None),
    ],
)
def test_render_preserves_settings_and_is_idempotent(client, files, event, matcher):
    assert paths(client) == files
    mcp, hooks, instructions = files
    args = ["mcp", "--level", "read"]
    if client == "codex":
        first = '# retained comment\r\n[mcp_servers.other]\r\ncommand = "other"\r\n'
    else:
        first = '{"mcpServers":{"other":{"command":"other"}}}'
    hook = {"type": "command", "command": "check"}
    original = hook if matcher is None else {"hooks": [hook]}
    before = {
        mcp: first,
        hooks: json.dumps({"hooks": {event: [original]}}),
        instructions: "# Existing instructions\r\n",
    }
    after = render(client, before, args)
    assert set(after) == set(before)
    expected = {"command": "vector", "args": args}
    if client == "codex":
        assert after[mcp].startswith(first)
        servers = tomllib.loads(after[mcp])["mcp_servers"]
    else:
        servers = json.loads(after[mcp])["mcpServers"]
        expected["type"] = "stdio"
    assert servers == {"other": {"command": "other"}, "vector": expected}

    generated = json.loads(after[hooks])
    expected_hook = {"type": "command", "command": f"vector agent hook {client}"}
    if matcher is None:
        assert generated["version"] == 1
        expected_hook["timeoutSec"] = 10
        entry = expected_hook
    else:
        entry = {"matcher": matcher, "hooks": [expected_hook]}
    assert generated["hooks"][event] == [original, entry]
    pre = generated["hooks"][event.replace("post", "pre").replace("Post", "Pre")]
    pre_hook, = pre if matcher is None else pre[0]["hooks"]
    assert pre_hook["command"] == f"vector agent hook {client} --pre"

    assert after[instructions].startswith(before[instructions])
    assert "vector guard live" in after[instructions]
    assert "vector guard task" in after[instructions]
    assert "trusted project" in after[instructions]
    after[hooks] = json.dumps(generated, separators=(",", ":"))
    assert render(client, after, args) == after


def test_shared_json_mcp_and_toml_string_escapes():
    args = ["mcp", "a\"\\b\n\x7f", "É 🧪"]
    claude = render("claude", {}, args)
    assert render("copilot", claude, args)[".mcp.json"] == claude[".mcp.json"]
    codex = render("codex", {}, args)
    assert tomllib.loads(codex[".codex/config.toml"])["mcp_servers"]["vector"]["args"] == args


@pytest.mark.parametrize(
    ("client", "path", "source", "message"),
    [
        ("claude", ".mcp.json", '{"secret-marker":0,"secret-marker":1}', "Repair"),
        ("copilot", ".mcp.json", '{"mcpServers":{"vector":{"url":"secret-marker"}}}', "Vector MCP"),
        ("codex", ".codex/config.toml", '[mcp_servers.vector]\ncommand="secret-marker"', "Vector MCP"),
        ("codex", ".codex/config.toml", 'mcp_servers = {other={command="secret-marker"}}', "extendable"),
        ("codex", ".codex/config.toml", '[features]\nhooks = false', "Enable Codex"),
        ("claude", ".claude/settings.json", '{"disableAllHooks":true}', "Enable Claude"),
        ("claude", ".claude/settings.json", '{"disabledMcpjsonServers":["vector"]}', "Enable the Vector MCP"),
        ("claude", ".claude/settings.json", '{"hooks":{"PostToolUse":"secret-marker"}}', "Use a list"),
        ("copilot", ".github/hooks/vector.json", '{"version":true}', "version 1"),
        ("claude", "CLAUDE.md", "<!-- vector2:agent setup begin -->\nsecret-marker", "instruction block"),
    ],
)
def test_invalid_merge_has_fixed_diagnostic(client, path, source, message):
    with pytest.raises(ValueError, match=message) as error:
        render(client, {path: source}, ["mcp"])
    assert "secret-marker" not in str(error.value)


def test_conflicting_hook_and_duplicate_hook():
    files = render("codex", {}, ["mcp"])
    path = ".codex/hooks.json"
    hooks = json.loads(files[path])
    groups = hooks["hooks"]["PostToolUse"]
    groups.append(groups[0].copy())
    with pytest.raises(ValueError, match="duplicate Vector"):
        render("codex", {**files, path: json.dumps(hooks)}, ["mcp"])

    groups.pop()
    groups[0]["matcher"] = "Bash"
    with pytest.raises(ValueError, match="existing Vector live hook"):
        render("codex", {**files, path: json.dumps(hooks)}, ["mcp"])


def test_existing_p30_setup_upgrades_only_its_hook_file():
    files = render("codex", {}, ["mcp"])
    path = ".codex/hooks.json"
    hooks = json.loads(files[path])
    pre = hooks["hooks"].pop("PreToolUse")
    files[path] = json.dumps(hooks)
    after = render("codex", files, ["mcp"])
    assert after == {**files, path: json.dumps({**hooks, "hooks": {**hooks["hooks"], "PreToolUse": pre}},
                                              indent=2) + "\n"}


def test_conflicting_inline_hook_and_alternative_exec():
    with pytest.raises(ValueError, match="existing Vector live hook"):
        render("codex", {".codex/config.toml": (
            '[[hooks.PostToolUse]]\nmatcher = "^apply_patch$"\n'
            '[[hooks.PostToolUse.hooks]]\ntype = "command"\ncommand = "vector agent hook codex"'
        )}, ["mcp"])

    with pytest.raises(ValueError, match="existing Vector live hook"):
        render("copilot", {".github/hooks/vector.json": json.dumps({
            "version": 1,
            "hooks": {"postToolUse": [{"type": "command", "exec": "vector", "args": ["agent", "hook", "copilot"]}]},
        })}, ["mcp"])


def test_unknown_client_diagnostic():
    with pytest.raises(ValueError, match="Choose claude, codex or copilot"):
        paths("secret-marker")


@pytest.mark.parametrize("number", ["1e-400", "1e400", "1234567890123456789.12345"])
def test_setup_cannot_round_unrelated_settings(number):
    with pytest.raises(ValueError, match="JSON"):
        render("claude", {".mcp.json": '{"other":' + number + '}'}, ["mcp"])
