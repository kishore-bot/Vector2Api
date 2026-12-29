"""The module `mcp_client`: tools of other MCP servers for the agents of the app.

Settings only, no Python to call:

    [mcp_client.tracker]
    kind = "mcp_client"
    url = "https://tracker.example.com/mcp"
    permission = "tracker:use"
    tools = ["search"]            # only read
    writes = ["create_issue"]     # wait for a yes
    agreed = ["search 3f2a..."]   # from `vector2 mcp-tools`

An agent names them as "mcp:tracker.search".
"""
