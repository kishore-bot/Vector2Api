"""Protocol adapters over one shared operation policy.

- `policy`: the single gate every adapter calls (exposure, permission, schema, size, approval).
- `jsonrpc`: JSON-RPC 2.0 with bounded batches. The base for the others.
- `a2a`: A2A agent card, tasks, streaming; server and HTTPS client.
- `agui`: AG-UI events framed for SSE and WebSocket.
- `a2ui`: validated declarative interface descriptions (data only).
- `oasf`, `utcp`: export records and manuals.
- `nlweb`: natural-language `ask` over the RAG search.
- `remote`: HTTPS-only, allowlisted, bounded client calls for remote peers.

Each adapter names the spec version it targets in its module docstring.
"""
