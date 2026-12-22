"""Use the independent MCP SDK to check application tool delegation."""

import asyncio
import os
import sys
from pathlib import Path

from mcp import Client, StdioServerParameters


async def check(project, server, ca, vector):
    options = StdioServerParameters(command=vector, args=[
        "mcp", "--level", "execute", "--app", "app.py",
        "--app-origin", server, "--app-ca", ca,
        "--expose", "Inventory.read", "--expose", "Inventory.private",
    ], cwd=Path(project), env={"VECTOR_MCP_TOKEN": "fixture-bound-token",
                               "PYTHONPATH": os.environ.get("VECTOR_MCP_SERVER_PYTHONPATH", "")})
    async with Client(options, read_timeout_seconds=8) as client:
        names = {tool.name for tool in (await client.list_tools()).tools}
        assert {"app.Inventory.read", "app.Inventory.private"} <= names
        found = await client.call_tool("app.Inventory.read", {"query_number": 7})
        assert found.structured_content == {"value": "first:7"}
        denied = await client.call_tool("app.Inventory.private", {})
        assert denied.is_error
        assert "E_FORBIDDEN" in denied.content[0].text
        stranger = await client.call_tool("app.Inventory.unlisted", {})
        assert stranger.is_error


if __name__ == "__main__":
    asyncio.run(check(*sys.argv[1:]))
