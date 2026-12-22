# P49 Streamable HTTP MCP

The remote implementation follows MCP 2026-07-28, checked on 2026-12-22.
The local stdio transport reuses its existing 2025-11-25 lifecycle. The
HTTP mount uses the stateless lifecycle and the same JSON-RPC machinery.

- [Streamable HTTP and request metadata](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http)
- [Versioning and discovery](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning)
- [OAuth resource server](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization)
- [Tools and structured results](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)
- [Official Python MCP SDK 2.4.0](https://pypi.org/project/mcp/2.4.0/)

## Enable an HTTP resource

Configure the app's P24 `[auth].audience` as the public MCP URL. The
OAuth issuer must issue access tokens for that resource. Assign the
configured MCP access permission and each query's permission to callers
who need them. Start the app's HTTP/3 listener on loopback. In the ASGI
host's lifespan, enter `MCPServer.running()` and dispatch HTTP requests
for the MCP path and its path-qualified protected resource metadata path
to the instance. The ASGI host supplies TLS, checks the transport's
connection limits and preserves the configured public Host header.
This adapter starts no listener itself.

```python
from vector2.ai.mcp import MCPServer

mcp = MCPServer(
    app,
    resource="https://catalog.example/mcp",
    permission="mcp.read",
    operations=("Catalog.item",),
    local_url="https://localhost:8443",
    ca="catalog-loopback-ca.pem",
    resources={"vector://catalog": "Catalog guide"},
    prompts={"guide": "Summarize the catalog."},
)
# ASGI HTTP paths /mcp and /.well-known/oauth-protected-resource/mcp
# are dispatched as await mcp(scope, receive, send).
```

The remote route exposes authenticated, explicitly selected unary queries
with declared operation permissions. Each request uses a P24-verified
caller for discovery and admission. Guard checks the current project rule
and records allow or deny without input values. The exact bearer token
stays within this protected resource and goes only to its trusted loopback
app listener, where the normal HTTP/3 operation verifies it again. Host,
Origin, metadata, body and admission checks precede app execution. The
static resource and prompt maps are optional and require the same MCP
access permission.

## Call an approved remote query

Create a client once in application setup and call it inside an
authenticated async handler. The app supplies a fixed endpoint, one
permission per exact tool name and P06-compatible dataclasses for JSON
arguments and structured output. Pass remote credentials as a P16
`Secret` provisioned for that remote resource and tie the credential
to one configured local tenant.

```python
from dataclasses import dataclass
from vector2.ai.mcp import MCPClient, RemoteEndpoint, RemoteTool

@dataclass
class ItemArgs:
    number: int

@dataclass
class ItemSummary:
    name: str

client = MCPClient({
    "catalog": RemoteEndpoint(
        url="https://supplier.example/mcp",
        tenant="wholesale",
        token=supplier_access_token,
        tools={
            "get_item": RemoteTool(
                permission="supplier.read", arguments=ItemArgs, output=ItemSummary,
            ),
        },
    ),
})

# Inside the handler.
summary = await client.call("catalog", "get_item", {"number": 42})
```

The client accepts bounded JSON and SSE results for the original request
ID and returns the checked structured object as data. Unknown output
fields, remote error details, invalid types and unstructured replies are
discarded. The client makes one HTTPS request without redirects.
Rate policy for app tools still applies at the existing app operation.
The remote HTTP server has global, tenant and caller in-flight limits.

## Scope

The remote HTTP server implements modern unary POST requests and replies
with JSON. It serves bearer-token resource metadata for the P24 issuer.
This phase delegates OAuth registration, authorization and token issuance
to the configured provider. The outbound client uses provisioned tokens
and a locally defined query catalog. Remote tool discovery, OAuth grants
and refresh, remote-advertised argument/header mappings, legacy remote
handshakes, subscriptions, multi-round-trip inputs and streaming progress
are outside this implementation. Remote commands require a separate review
policy. The local stdio server still handles its negotiated protocol
versions. The app has no MCP runtime dependency when the feature is unused.

## WSL verification

The SDK ran in its own Python 3.14 environment and the app used CPython
3.15.2. Both sides connected only to loopback test servers. Tokens and
certificates came from the existing P24 fixture.

```text
PYO3_PYTHON=~/vector2/venv/bin/python CARGO_TARGET_DIR=~/vector2/target cargo build --offline -p v2-python
Finished dev profile [unoptimized + debuginfo] target(s) in 13.05s

PYTHONPATH=python VECTOR_MCP_SDK_PYTHON=~/vector2/client27/bin/python \
  ~/vector2/venv/bin/python -m pytest --tb=short -q -s -W error tests/test_ai_mcp.py
Official MCP SDK used the modern TLS endpoint, listed capabilities and called the app query.
17 passed in 3.52s

PYTHONPATH=python VECTOR_TEST_PG=~/vector2/pg/19/bin \
  VECTOR_MCP_SDK_PYTHON=~/vector2/client27/bin/python \
  ~/vector2/venv/bin/python -m pytest --tb=short -q -s -W error \
    tests/test_ai_mcp.py tests/test_mcp_protocol.py tests/test_auth.py
Official MCP SDK used the modern TLS endpoint, listed capabilities and called the app query.
68 passed in 24.18s

cargo fmt --all --check
PYO3_PYTHON=~/vector2/venv/bin/python CARGO_TARGET_DIR=~/vector2/target \
  cargo clippy --offline -p v2-python -- -D warnings
Finished dev profile [unoptimized + debuginfo] target(s) in 6.99s
```

The custom Cargo cache was missing `ratatui`. The default offline cache
resolved it. An older extension copied with the source initially masked
the fresh build. Moving that copy out of the test package fixed
collection. Early SDK attempts imported pytest from the SDK environment
and used the v1 HTTP dependency name. The standalone SDK proof uses
the installed 2.4.0 SDK and its httpx2 transport. The SDK also found
missing cache metadata on list results. Modern cacheable results now
carry a private scope and zero TTL.

The first combined auth and MCP run passed 67 tests and could not start
the PostgreSQL fixture. The second run set `VECTOR_TEST_PG` and passed
all 68 tests.

Each mutation changed one check in a disposable WSL source copy, ran the
corresponding pytest case, and restored the original file.

```text
caught origin validation
caught mirrored method validation
caught mirrored name validation
caught protocol version validation
caught request body limit
caught caller admission
caught tenant admission
caught remote credential tenant isolation
caught typed output decoding
caught permission-filtered tool discovery
10 planted defects caught
```
