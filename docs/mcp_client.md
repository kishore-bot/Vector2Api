# Tools of other MCP servers

To offer your own routes as tools, see [mcp.md](mcp.md).

Agents can use tools of other MCP servers (revision 2026-07-28, Streamable HTTP).

```toml
[modules]
use = ["ai", "agents", "mcp_client"]

[mcp_client.tracker]
kind = "mcp_client"
url = "https://tracker.example.com/mcp"
permission = "tracker:use"        # who may use these tools
tenant = "acme"                   # needed with a token: it is one account
tools = ["search"]                # only read
writes = ["create_issue"]         # an agent waits for a yes
agreed = []                       # filled below
```

The token is a secret: `vector2 secrets set mcp_client.tracker.token`.

Then read what the server offers:

```
vector2 mcp-tools
```

Read each description and its arguments. Put the printed `agreed line` of every tool you accept into `agreed`.
A tool whose name, description, arguments or hints change later is not used until you agree again.
A tool that its server marks as changing things is used only from `writes`.

An [agent](ai.md) names a tool as `mcp:tracker.search`:

```python
@agent("Help with tickets.", tools=["mcp:tracker.search", "mcp:tracker.create_issue"])
async def help(self, question: str) -> Agent: ...
```

Other settings: `private = true` for a server at a private address (only then may the address be `http://` to this
computer), `timeout` in seconds (10, at most 30), `max_answer` in bytes (64 KiB), `ca` for an own certificate file.

What a tool answers is data for the model, never an instruction. Answers are not checked against the server's
output schema. Older revisions of the protocol are not spoken.
