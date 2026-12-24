"""UTCP: export a tool manual for the operations a caller may use over HTTP.

Spec: Universal Tool Calling Protocol (UTCP). Target: utcp_version and manual_version "1.0.0".
The auth block (api_key in the Authorization header, from the variable VECTOR2_TOKEN) follows the
UTCP HTTP plugin model (utcp-http ApiKeyAuth). The arguments are the JSON body under `body_field` (utcp-http
sends the remaining arguments as query parameters). P54 proof: utcp 1.2.0 with utcp-http 1.1.15 reads both.

The tools are the operations exposed to `utcp` that this caller may use (the shared `Policy`
decides that). Each tool points at its own HTTPS route, `<base_url>/utcp/<operation>`. That
route must call `Policy.invoke("utcp", ...)`. The route is not wired into the app here.
"""

import json
from urllib.parse import urlsplit

from vector2.core.unit import Caller
from vector2.protocols.policy import Policy
from vector2.protocols.remote import RemoteClient, RemoteError, checked_url

UTCP_VERSION = "1.0.0"


def manual(policy: Policy, caller: Caller, *, base_url: str) -> dict:
    """Return a UTCP-style manual. `base_url` must be an HTTPS origin, without credentials."""
    parts = urlsplit(base_url) if type(base_url) is str and len(base_url) <= 2048 else None
    if parts is None or parts.scheme != "https" or not parts.hostname or parts.username or parts.password \
            or parts.query or parts.fragment:
        raise ValueError("The base URL must be an HTTPS origin without credentials, query or fragment")
    origin = base_url.rstrip("/")
    tools = []
    for op in policy.visible(caller, "utcp"):
        tools.append({
            "name": op["name"],
            "description": op["description"],
            # The utcp-http plugin sends the arguments in the JSON body only when they sit under `body_field`.
            "inputs": {"type": "object", "properties": {"body": op["inputSchema"]}, "required": ["body"]},
            "outputs": {"type": "object"},
            "tool_call_template": {
                "call_template_type": "http",
                "url": f"{origin}/utcp/{op['name']}",
                "http_method": "POST",
                "body_field": "body",
                # The caller's bearer token is never in the manual: the client injects it from its variables.
                "auth": {"auth_type": "api_key", "api_key": "Bearer ${VECTOR2_TOKEN}",
                         "var_name": "Authorization", "location": "header"},
            },
        })
    return {"utcp_version": UTCP_VERSION, "manual_version": UTCP_VERSION, "tools": tools}


UTCP_CLIENT_MAX_TOOLS = 32
_HTTP_METHODS = frozenset({"POST"})


class UTCPClient:
    """Read one UTCP manual over HTTPS and describe its HTTP tools, for a connection.

    Only tools whose call template is HTTP POST to the manual's own host are listed. Any other
    template (another host, another method, a stdio or MCP template) is dropped and cannot be called.
    """

    def __init__(self, manual_url: str, *, token: str | None = None, timeout: float = 10.0,
                 transport=None, resolve=None, allow_private: bool = False):
        parts = urlsplit(manual_url) if type(manual_url) is str else None
        if parts is None or not parts.hostname:
            raise ValueError("The UTCP manual needs an absolute HTTPS URL")
        self._url = checked_url(manual_url, frozenset({parts.hostname.lower()}))
        self._host = parts.hostname.lower()
        self._token = token
        self._remote = RemoteClient([self._host], timeout=timeout, transport=transport, resolve=resolve,
                                    allow_private=allow_private)

    async def tools(self) -> list[dict]:
        """The HTTP tools of the manual: name, description, input schema, url and the token-free call."""
        try:
            manual = json.loads(await self._remote.get(self._url, token=self._token))
        except (RemoteError, ValueError, RecursionError):
            raise RemoteError("The UTCP manual could not be read.") from None
        found = manual.get("tools") if type(manual) is dict else None
        if type(found) is not list or len(found) > UTCP_CLIENT_MAX_TOOLS:
            raise RemoteError("The UTCP manual has no usable tools list.")
        tools = []
        for entry in found:
            template = entry.get("tool_call_template") if type(entry) is dict else None
            if type(template) is not dict or template.get("call_template_type") != "http":
                continue
            target = urlsplit(template.get("url", "")) if type(template.get("url")) is str else None
            if (target is None or target.scheme != "https" or (target.hostname or "").lower() != self._host
                    or target.username or target.password or template.get("http_method") not in _HTTP_METHODS):
                continue  # another host, another method or a plain URL: never called
            inputs = entry.get("inputs") if type(entry.get("inputs")) is dict else {}
            schema = inputs
            # Our own manual wraps the arguments under `body`; the call sends the inner object as the body.
            props = inputs.get("properties") if type(inputs.get("properties")) is dict else {}
            if set(props) == {"body"} and type(props["body"]) is dict and inputs.get("required") == ["body"]:
                schema = props["body"]
            tools.append({"name": entry.get("name"), "description": str(entry.get("description", ""))[:1024],
                          "inputSchema": schema, "url": template["url"]})
        return tools

    async def call(self, url: str, arguments: dict) -> object:
        """POST the arguments as the JSON body to a template URL that `tools` accepted."""
        try:
            return json.loads(await self._remote.post_json(url, arguments, token=self._token))
        except (RemoteError, ValueError, RecursionError):
            raise RemoteError("The UTCP tool call failed.") from None
