# MCP: your routes as tools of AI agents

The module `mcp` lets an agent of somebody else use routes that you name, over
the Model Context Protocol. A tool call is a normal call of the route, by the
caller of the request. For agents inside your app see [ai.md](ai.md).

```toml
[server]
http_tcp = true
[modules]
use = ["mcp"]
[mcp]
tools = ["Orders.get"]        # routes that only read
writes = ["Orders.cancel"]    # routes that change something
```

```python
from dataclasses import dataclass

from vector2 import App, Caller, command, query, unit


@dataclass
class Order:
    id: int
    state: str


@unit
class Orders:
    @query(allow="orders")
    def get(self, order: int) -> Order:
        """One order of the shop, by its number."""
        return Order(order, "open")

    @command(allow="orders")
    def cancel(self, order: int) -> Order:
        """Cancels an order."""
        return Order(order, "cancelled")


app = App(Orders, tokens={"ann-token": Caller("shop", "ann", ("orders",))})
```

The name of a tool is `Unit.method`, its description the docstring, and its
schemas come from your types. `tokens=` works in `dev` only.

## What you see

```sh
URL=https://127.0.0.1:8443/mcp
call() {
  curl -sk "$URL" -H 'authorization: Bearer ann-token' \
    -H 'content-type: application/json' -H 'accept: application/json, text/event-stream' \
    -H 'mcp-protocol-version: 2025-11-25' -d "$1"
  echo
}
call '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{}}}'
call '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
call '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"Orders.get","arguments":{"order":7}}}'
```

The last answer:

```json
{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"{\"id\":7,\"state\":\"open\"}"}],"structuredContent":{"id":7,"state":"open"},"isError":false}}
```

## Settings of `[mcp]`

| Key | Default | Limit and meaning |
| --- | --- | --- |
| `tools` | empty | routes that read (`@query`) |
| `writes` | empty | routes that change (`@command`); both lists together 1 to 128 names |
| `permission` | none | a permission that every caller of `/mcp` needs |
| `origins` | empty | web pages that may call, at most 16, such as `https://app.example.com` |
| `resource` | none | the public URL of the endpoint, ending in `/mcp` |
| `authorization_servers` | empty | at most 8 URLs; needs `resource` |
| `max_answer` | 262144 | 1024 to 4194304 bytes of one answer; a longer one is cut and marked as an error |
| `path` | `/mcp` | cannot be changed |

URLs are HTTPS, or HTTP to this computer. The body of a request is at most
262144 bytes. With `authorization_servers`, a client finds them at
`/.well-known/oauth-protected-resource/mcp`, with the permissions of your tools as the
scopes to ask for; the tokens are checked as on every route ([oidc.md](oidc.md),
[login.md](login.md)). With the module [`oauth`](oauth.md#ai-agents-mcp) this app is that
server itself.

## Who may call

Only a signed-in caller. `tools/list` shows a tool only to a caller who holds
the `allow` of its route. `tools/call` runs the route through the engine, so
permission, tenant, `rate`, guards and type checks are those of a request. A
`public=True` route cannot be a tool.

No yes is asked for a `writes` tool: the program of the agent decides that. The
list marks a tool of `tools` with `readOnlyHint`.

## Faults

| Answer | When |
| --- | --- |
| 401 | no token, or a wrong one |
| 403 | the `permission` is missing, or the `Origin` is not in `origins` |
| 405 | `GET` or `DELETE` |
| 406 | `accept` lacks `application/json` or `text/event-stream` |
| 415 | the body is not `application/json` |
| 400, `-32020` | the `mcp-` headers are missing or do not match the body |
| 400, `-32022` | a protocol version that is not served |
| 200, `-32602` | an unknown tool, also one the caller may not use |
| 200, `"isError":true` | the route answered an error; a 4xx body is given to the model |

A name in `tools` or `writes` that cannot be a tool stops the start: an unknown
name, a stream, a public route or a route in the wrong list. `vector2 check` says
the same with the line of `vector.toml`, as `mcp.route`.
A route with a form or a file answers `"isError":true`.

## Versions

Served: 2026-07-28, 2025-11-25 and 2025-06-18. A request of 2026-07-28 says its
version in `_meta` and in headers, with `mcp-method` and, for a call,
`mcp-name`; it has no `initialize`.

## Test it
No agent is needed: run `vector2 dev` and send the commands above, or send the
same requests from a test to `app.serve(port=0)` with `tokens=`.
Without a port, `vector2.testing` calls it too (`use = ["mcp", "testing"]`):

```python
HEADERS = {"accept": "application/json, text/event-stream", "mcp-protocol-version": "2025-11-25"}
LIST = {"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}


async def test_the_tools_of_a_customer():
    async with Client(app) as client:
        ann = caller("ann", tenant="shop", allow=["orders"])
        listed = await client.post("/mcp", json=LIST, headers=HEADERS, caller=ann)
        assert [one["name"] for one in listed.json["result"]["tools"]] == ["Orders.cancel", "Orders.get"]
```

## Limits

- Tools only: no resources, no prompts, no sessions, no stream of answers.
- All tools come in one page. The list changes only with a new start.
- A description is cut after 4096 bytes.
