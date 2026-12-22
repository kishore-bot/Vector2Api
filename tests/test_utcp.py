"""P54 UTCP export: tools are the callable operations for this caller, each with an HTTPS route."""

import pytest

from protocol_fixtures import ALICE, READER, build_policy
from vector2.protocols.utcp import UTCP_VERSION, manual


def test_manual_lists_the_callers_tools_with_their_own_routes():
    doc = manual(build_policy(), READER, base_url="https://api.example/")
    assert doc["utcp_version"] == UTCP_VERSION
    tools = {tool["name"]: tool for tool in doc["tools"]}
    assert "items.add" not in tools and "admin.wipe" not in tools and "items.hidden" not in tools
    assert tools["items.echo"]["tool_call_template"]["url"] == "https://api.example/utcp/items.echo"
    assert tools["items.echo"]["inputs"]["properties"]["body"]["additionalProperties"] is False
    assert "items.add" in {tool["name"] for tool in manual(build_policy(), ALICE, base_url="https://api.example")["tools"]}


def test_base_url_must_be_a_plain_https_origin():
    for base in ("http://api.example", "https://api.example/?x=1", "https://u:p@api.example",
                 "https://api.example#frag", "api.example"):
        with pytest.raises(ValueError):
            manual(build_policy(), READER, base_url=base)
