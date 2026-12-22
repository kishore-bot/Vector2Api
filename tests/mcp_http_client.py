"""Run the independent MCP client in its SDK's Python environment."""

import asyncio
import ssl
import sys

import httpx2
from mcp import Client
from mcp.client.streamable_http import streamable_http_client


async def check(resource, ca):
    """List capabilities and call a real protected app query over TLS."""
    token = sys.stdin.read()
    async with httpx2.AsyncClient(verify=ssl.create_default_context(cafile=ca), trust_env=False,
                                  headers={"Authorization": f"Bearer {token}"}) as http:
        async with Client(streamable_http_client(resource, http_client=http)) as client:
            assert client.protocol_version == "2026-07-28"
            assert [tool.name for tool in (await client.list_tools()).tools] == ["app.Catalog.item"]
            result = await client.call_tool("app.Catalog.item", {"query_number": 9})
            assert result.structured_content["value"] == {"catalog": "blue", "number": 9}
            assert len((await client.list_resources()).resources) == 1
            resource = await client.read_resource("vector://catalog")
            assert resource.contents[0].text == '"catalog guide"'
            assert len((await client.list_prompts()).prompts) == 1
            assert (await client.get_prompt("guide")).messages[0].content.text == "Summarize catalog."
    print("Official MCP SDK used the modern TLS endpoint, listed capabilities and called the app query.")


if __name__ == "__main__":
    asyncio.run(check(*sys.argv[1:]))
