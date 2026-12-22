"""UTCP: export a tool manual for the operations a caller may use over HTTP.

Spec: Universal Tool Calling Protocol (UTCP). Target: utcp_version and manual_version "1.0.0".
The auth block (api_key in the Authorization header, from the variable VECTOR2_TOKEN) follows the
UTCP HTTP plugin model (utcp-http ApiKeyAuth). The arguments are the JSON body under `body_field` (utcp-http
sends the remaining arguments as query parameters). P54 proof: utcp 1.2.0 with utcp-http 1.1.15 reads both.

The tools are the operations exposed to `utcp` that this caller may use (the shared `Policy`
decides that). Each tool points at its own HTTPS route, `<base_url>/utcp/<operation>`. That
route must call `Policy.invoke("utcp", ...)`. The route is not wired into the app here.
"""

from urllib.parse import urlsplit

from vector2.core.unit import Caller
from vector2.protocols.policy import Policy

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
