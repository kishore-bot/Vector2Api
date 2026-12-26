"""Operator permissions must hold over the installed CLI, including direct calls."""

import json
import sys

import pytest
from test_mcp_cli import session

from vector2.devtools.mcp.runner import run_isolated_tests
from vector2.devtools.scaffold.new import new_project


@pytest.mark.parametrize("role", ["coding", "security", "performance", "release"])
@pytest.mark.parametrize("level", ["read", "execute", "write"])
@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_discovery_and_invocation_agree(tmp_path, role, level):
    (tmp_path / "features").mkdir()
    tools, replies = session(tmp_path, ["--role", role, "--level", level, "--allow-tests", "--allow-db-doctor"], [
        ("run_tests", {}), ("check_database", {}), ("create_unit", {"name": "reports"}),
        ("project_map", {"role": "coding", "level": "write"}), ("read_secrets", {}),
    ])
    write = role == "coding" and level == "write"
    allowed = [level != "read", level != "read" and role in {"coding", "performance"}, write, False, False]
    for name, enabled, reply in zip(("run_tests", "check_database", "create_unit"), allowed, replies):
        assert (name in tools) == enabled
        assert ("result" in reply) == enabled
    for reply, enabled in zip(replies, allowed, strict=True):
        if not enabled:
            assert reply["error"]["code"] == -32602
    assert (tmp_path / "features/reports/unit.py").is_file() == write


@pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")
def test_config_redaction_and_read_ceiling(tmp_path):
    new_project("sample", tmp_path)
    root = tmp_path / "sample"
    (root / "vector.toml").write_text('[database]\npassword = "private-marker"\n')
    (root / ".env").write_text("TOKEN=private-marker")
    tools, replies = session(root, ["--level", "read", "--allow-tests"], [
        ("inspect_config", {}), ("run_tests", {}), ("inspect_config", {"path": ".env"}),
        ("project_map", {}), ("security_scan", {}),
    ])
    assert "run_tests" not in tools
    config = replies[0]["result"]["structuredContent"]
    assert config["sections"] == ["database"] and config["secrets"] == "<redacted>"
    assert replies[1]["error"]["code"] == replies[2]["error"]["code"] == -32602
    assert "private-marker" not in json.dumps(replies)


@pytest.mark.skipif(sys.platform != "linux", reason="The MCP test runner uses Linux process groups")
def test_runner_stages_only_project_python_and_discards_changes(tmp_path):
    (tmp_path / "tests").mkdir()
    for name in (".env", "secrets.py", "vector.toml", "data.json"):
        (tmp_path / name).write_text("private-marker")
    (tmp_path / "tests/test_local.py").write_text(
        "from pathlib import Path\n"
        "def test_snapshot():\n"
        "    assert not any(Path(p).exists() for p in ('.env', 'secrets.py', 'vector.toml', 'data.json'))\n"
        "    Path('created').touch()\n"
    )
    assert run_isolated_tests(tmp_path)["status"] == "passed"
    assert not (tmp_path / "created").exists()
    (tmp_path / "untrusted.py").symlink_to(tmp_path / "data.json")
    assert run_isolated_tests(tmp_path)["status"] == "unavailable"


@pytest.mark.parametrize("excluded", ["test_password.py", "auth/secrets/test_example.py"])
def test_filtered_tests_cannot_turn_failure_into_success(tmp_path, excluded):
    blocked = tmp_path / "tests" / excluded
    blocked.parent.mkdir(parents=True)
    blocked.write_text("def test_fail(): assert False\n")
    (tmp_path / "tests/test_visible.py").write_text("def test_pass(): pass\n")
    assert run_isolated_tests(tmp_path)["status"] == "unavailable"
