# Experimental protocol adapters

Install the individual feature wheels before use. Each adapter requires explicit activation in application code or configuration.

## AG-UI

The [AG-UI 1.0 HTTP/SSE binding](https://docs.ag-ui.com/spec/1.0/basic/transports) can call one named, non-streaming read route at a time.

~~~toml
[modules]
use = ["agui"]

[agui]
permission = "agui:use"
routes = ["Orders.read"]
~~~

Send POST /agui with a bearer token, JSON content type and a 1.0 run input. The caller must have the adapter permission and the route's own permissions. The verified caller accompanies the invocation through the engine, including its usual tenant, guard, rate and input checks.

~~~json
{
  "threadId": "orders",
  "runId": "run_1",
  "protocolVersion": "1.0",
  "messages": [],
  "forwardedProps": {"operation":"Orders.read","arguments":{}}
}
~~~

This run form uses empty messages, tools, context and state. The HTTP read returns a bounded sequence of SSE frames after the read finishes.

## A2UI

`vector2.a2ui.surface` builds one literal `createSurface` message for the [A2UI 1.0 Basic Catalog](https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json).

~~~python
from vector2.a2ui import Text, surface

message = surface("orders", (Text("root", "Orders"),))
~~~

Enable `a2ui` in the modules list and use the helper in a request or command. `Surface.wire` contains the checked JSON.

The supported components are Text, Image, Button, Row and Column. Image origins and button event names require explicit allowlists. Treat display text as data. An app that binds button events to actions must enforce normal action permissions. The helper builds a message, with no renderer, callbacks or network requests.

## UTCP

`vector2.utcp.Remote` lists and calls configured [UTCP v1.1](https://www.utcp.io/migration-v1.0-to-v1.1) JSON POST tools with a separately verified caller. It uses a fixed HTTPS origin and paths chosen at startup, the caller's configured tenant and permission, and the existing HTTPS client with private-address refusal and no redirects.

~~~toml
[utcp]
origin = "https://catalog.example"
manual_path = "/utcp"
tenant = "orders"
permission = "catalog:read"
tools = ["list=/tools/list"]
~~~

Include `utcp` in the existing modules list. An optional vault secret `utcp.token` supplies the origin's bearer token. The app asks for `vector2.utcp.Remote` by type and calls `tools()` or `call("list", ())` in a verified async request handler. Pass typed `Argument` values for a tool that needs arguments. `RemoteResult.untrusted_json` holds the validated JSON bytes. The manual must agree with the literal name, method, URL and body mapping. Tool names, descriptions, schemas and results are data. The app can produce a manual with `vector2.utcp.manual` in an authenticated async handler over existing authenticated POST endpoints.

## OASF

`vector2.oasf.record` exports an [OASF 1.2.0](https://agntcy.org/changelog) base record. Enable `oasf` in the modules list, then pass an `Agent` declaration in a verified async request handler. Give the record an explicit creation time, authors, an HTTPS locator, and skill IDs and names from the current taxonomy. Each skill also names an app permission. The helper includes only the skills the caller may read and leaves directory publication to the app.

## NLWeb

Enable `nlweb` and the configured RAG module, then set `[nlweb] enabled = true`. The [NLWeb 0.55](https://github.com/nlweb-ai/website/blob/main/NLWEBSPEC.md) HTTP subset accepts a JSON POST /ask with a bearer token for a user holding `rag:search`.

~~~json
{"query":{"text":"delivery dates"},"meta":{"version":"0.55"}}
~~~

The verified tenant scopes the read. Results contain up to five schema.org Quotation items. This adapter serves synchronous search with bounded text. Promises, SSE, MCP and client-selected sites are outside this subset.
