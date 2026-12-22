"""A2UI: validated, declarative interface descriptions. Data only, never script.

Spec: A2UI (agent-to-user interface, declarative JSON). Target: a minimal subset of its
component idea. Unsure: the public spec changed quickly and its component names and
props may differ. The component set here is our own small list: Text, Image, Button,
Row, Column. Check it against the spec before a release.

A description is a JSON tree. The validator accepts only the listed components and their
listed fields (so `on*`, `script`, `html`, `href`, `style` and the like are refused by name),
scalar text values, HTTPS image URLs, and button actions that name an operation the caller
passes in as exposed to `a2ui`. Limits: 32 KiB JSON, depth 6, 100 nodes, text 2000 characters.
Text is data: a client must render it as plain text. The output is a normalised copy.
"""

import json
from collections.abc import Collection
from urllib.parse import urlsplit

SPEC = "A2UI (minimal subset, unverified)"
MAX_BYTES = 32 * 1024
MAX_DEPTH = 6
MAX_NODES = 100
MAX_TEXT = 2000
_PROPS = {
    "Text": {"text": str},
    "Image": {"url": str, "alt": str},
    "Button": {"label": str, "action": str},
    "Row": {},
    "Column": {},
}
_CONTAINERS = frozenset({"Row", "Column"})


class A2UIError(ValueError):
    """The description is refused. The message says what to fix."""


def validate(description: object, *, operations: Collection[str] = ()) -> dict:
    """Return a checked copy of the description. `operations` lists the actions a button may name."""
    try:
        size = len(json.dumps(description, allow_nan=False, ensure_ascii=False).encode("utf-8"))
    except (ValueError, TypeError, RecursionError):
        raise A2UIError("Send finite JSON only.") from None
    if size > MAX_BYTES:
        raise A2UIError("Keep the description within 32 KiB.")
    if type(description) is not dict or set(description) != {"root"}:
        raise A2UIError("Send an object with one key: root.")
    return {"root": _node(description["root"], depth=1, counter=[0], operations=frozenset(operations))}


def _node(node, *, depth, counter, operations):
    if depth > MAX_DEPTH:
        raise A2UIError("Keep nesting within 6 levels.")
    counter[0] += 1
    if counter[0] > MAX_NODES:
        raise A2UIError("Keep the description within 100 nodes.")
    if type(node) is not dict:
        raise A2UIError("Each node is an object.")
    kind = node.get("component")
    if type(kind) is not str or kind not in _PROPS:
        raise A2UIError("Use one of the components: Text, Image, Button, Row, Column.")
    allowed = set(_PROPS[kind]) | {"component", "children"}
    for key in node:
        # Anything not listed (on*, script, html, href, src on non-images, ...) is refused by name.
        if key not in allowed:
            raise A2UIError(f"Remove the field {key!r}: it is not allowed for {kind}.")
    out = {"component": kind}
    for key, shape in _PROPS[kind].items():
        if key in node:
            value = node[key]
            if type(value) is not shape or len(value) > MAX_TEXT:
                raise A2UIError(f"Field {key} of {kind} needs a string up to 2000 characters.")
            out[key] = value
    if kind == "Image" and "url" in out:
        parts = urlsplit(out["url"])
        if parts.scheme != "https" or not parts.hostname or parts.username or parts.password:
            raise A2UIError("Image URLs must be HTTPS without credentials.")
    if kind == "Button":
        if out.get("action") not in operations:
            raise A2UIError("A button action must name an operation exposed to a2ui.")
    children = node.get("children", [])
    if children and kind not in _CONTAINERS:
        raise A2UIError(f"{kind} cannot hold children.")
    if type(children) is not list:
        raise A2UIError("Children are a list.")
    if children:
        out["children"] = [_node(child, depth=depth + 1, counter=counter, operations=operations)
                           for child in children]
    return out
