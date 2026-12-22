"""Check the installed CLI boundary before any subprocess can run."""

import json
import subprocess
import sys

import pytest
from test_dev import VECTOR
from test_mcp_protocol import handshake, request

# Each MCP call is recorded by Guard, which runs only on Linux.
pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="Guard runs only on Linux")


def session(root, options, calls):
    messages = handshake() + [request("tools/list", 1)]
    messages.extend(request("tools/call", i, name=name, arguments=args)
                    for i, (name, args) in enumerate(calls, 2))
    result = subprocess.run(
        [VECTOR, "mcp", *options], cwd=root, timeout=15, check=True,
        input="".join(json.dumps(item) + "\n" for item in messages),
        capture_output=True, text=True,
    )
    assert "private-marker" not in result.stdout + result.stderr
    init, listed, *responses = map(json.loads, result.stdout.splitlines())
    assert init["id"] == 0
    return {tool["name"] for tool in listed["result"]["tools"]}, responses


def test_read_only_session_cannot_execute_code(tmp_path):
    (tmp_path / "app.py").write_text(
        "from pathlib import Path\nPath('executed').touch()\nraise RuntimeError('private-marker')\n"
    )
    tools, results = session(tmp_path, [], [
        ("run_tests", {}), ("check_database", {}), ("project_map", {"root": ".."}),
        ("inspect_unit", {"unit": "../private-marker"}), ("project_map", {}),
    ])
    assert not tools.intersection({"run_tests", "check_database"})
    assert [r["error"]["code"] for r in results[:-1]] == [-32602] * 4
    assert results[-1]["result"]["structuredContent"]["units"] == []
    assert not (tmp_path / "executed").exists()


def test_execute_flags_are_independent_and_never_accept_commands(tmp_path):
    for option, allowed, denied in [
        ("--allow-tests", "run_tests", "check_database"),
        ("--allow-db-doctor", "check_database", "run_tests"),
    ]:
        tools, results = session(tmp_path, [option], [
            (allowed, {"command": "private-marker"}), (denied, {}), (allowed, {}),
        ])
        assert allowed in tools and denied not in tools
        assert [r["error"]["code"] for r in results[:2]] == [-32602, -32602]
        assert results[2]["result"]["isError"]


def test_mcp_stops_at_startup_off_linux(tmp_path, monkeypatch, capsys):
    from vector2.cli.main import main

    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "platform", "win32")
    assert main(["mcp"]) == 1
    assert "vector mcp needs Linux" in capsys.readouterr().err
