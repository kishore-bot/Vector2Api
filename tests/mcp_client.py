"""Independent smoke test. Run with the official MCP SDK and vector on PATH."""

import asyncio
import json
import shutil
import subprocess
import tempfile
import tomllib
from pathlib import Path

from mcp import Client, StdioServerParameters


async def check():
    """Exercise the installed CLI using SDK discovery and both capability sets."""
    vector = shutil.which("vector")
    assert vector
    with tempfile.TemporaryDirectory() as folder:
        subprocess.run([vector, "new", "sample", "--no-venv"], cwd=folder, check=True,
                       stdout=subprocess.DEVNULL)
        root = Path(folder, "sample")
        for name in ("claude", "codex", "copilot"):
            subprocess.run([vector, "agent", "setup", name], cwd=root, check=True,
                           stdout=subprocess.DEVNULL, timeout=25)
            if name == "codex":
                config = tomllib.loads((root / ".codex/config.toml").read_text())["mcp_servers"]["vector"]
            else:
                config = json.loads((root / ".mcp.json").read_text())["mcpServers"]["vector"]
            configured = StdioServerParameters(command=config["command"], args=config["args"], cwd=root)
            async with Client(configured, read_timeout_seconds=20) as client:
                tools = {tool.name for tool in (await client.list_tools()).tools}
                assert "project_map" in tools
                assert tools.isdisjoint({"create_unit", "run_tests", "check_database"})
                assert (await client.call_tool("project_map", {})).structured_content["units"][0]["name"] == "Hello"
            print(name, "generated MCP command passed")
        server = StdioServerParameters(command=vector, args=["mcp"], cwd=root)
        async with Client(server, read_timeout_seconds=40) as client:
            tools = {tool.name for tool in (await client.list_tools()).tools}
            assert tools == {"project_map", "explain", "inspect_unit", "explain_contract",
                             "security_scan", "check_architecture", "inspect_config",
                             "find_code", "who_uses", "decisions", "check_code"}
            assert (await client.call_tool("inspect_config", {})).structured_content["present"]
            project = (await client.call_tool("project_map", {})).structured_content
            assert project["units"][0]["name"] == "Hello"
            unit = await client.call_tool("explain", {"unit": "Hello"})
            assert unit.structured_content["operations"][0]["name"] == "greet"
            operation = await client.call_tool("explain_contract", {"contract": "Hello.greet"})
            assert operation.structured_content["returns"] == "Greeting"
            assert (await client.call_tool("inspect_unit", {"unit": "Missing"})).is_error
            for name in ("security_scan", "check_architecture"):
                assert (await client.call_tool(name, {})).structured_content["ok"]
            resources = (await client.list_resources()).resources
            assert len(resources) == 4
            for resource in resources:
                response = await client.read_resource(resource.uri)
                assert json.loads(response.contents[0].text) == project[resource.name]
            prompts = (await client.list_prompts()).prompts
            assert {p.name for p in prompts} == {"review_change", "explain_project"}
            for prompt in prompts:
                assert (await client.get_prompt(prompt.name)).messages
            print("MCP", client.protocol_version, "read tools, resources and prompts passed")
        server = StdioServerParameters(command=vector, args=["mcp", "--allow-tests"], cwd=root)
        async with Client(server, read_timeout_seconds=40) as client:
            run = await client.call_tool("run_tests", {})
            assert run.structured_content["status"] == "passed"
            (root / "tests/test_failure.py").write_text("def test_failure(): assert False, 'private-marker'\n")
            run = await client.call_tool("run_tests", {})
            assert run.is_error and "private-marker" not in str(run)
            print("Test execution and failure redaction passed")
        server = StdioServerParameters(command=vector, args=["mcp", "--level", "write"], cwd=root)
        async with Client(server, read_timeout_seconds=40) as client:
            tools = {tool.name for tool in (await client.list_tools()).tools}
            assert "create_unit" in tools and "run_tests" not in tools
            created = await client.call_tool("create_unit", {"name": "shipping"})
            assert created.structured_content["status"] == "created"
            assert (root / "features/shipping/unit.py").is_file()
            assert (await client.call_tool("create_unit", {"name": "shipping"})).is_error
            print("Write access and overwrite refusal passed")


if __name__ == "__main__":
    asyncio.run(check())
