"""UTCP: export a tool manual for the operations a caller may use over HTTP.

Spec: Universal Tool Calling Protocol (UTCP). Target: utcp_version and manual_version "1.0.0".
UNVERIFIED: the manual field names (tools, inputs, outputs, tool_call_template,
call_template_type) are written from memory of the spec. Check them before publishing a manual.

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
            "inputs": op["inputSchema"],
            "outputs": {"type": "object"},
            "tool_call_template": {
                "call_template_type": "http",
                "url": f"{origin}/utcp/{op['name']}",
                "http_method": "POST",
            },
        })
    return {"utcp_version": UTCP_VERSION, "manual_version": UTCP_VERSION, "tools": tools}
