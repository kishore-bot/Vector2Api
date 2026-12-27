"""The OASF and UTCP exports see only the named caller's permissions."""

import json
import os
from datetime import datetime, timezone

import pytest

if not os.environ.get("VECTOR2_TEST_EXPERIMENTAL"):
    pytest.skip("the experimental protocol modules are not installed", allow_module_level=True)

from vector2 import App, Caller, query, unit  # noqa: E402
from vector2.oasf import Agent, Skill, record  # noqa: E402
from vector2.utcp import ExportTool, Field, manual  # noqa: E402


@unit
class Catalogue:
    @query
    async def agent(self) -> str:
        return record(Agent(
            "example.test/orders", "1.0.0", "Orders", "https://example.test/a2a",
            datetime(2026, 12, 1, tzinfo=timezone.utc), ("Example",), (
                Skill(201, "images_computer_vision/image_segmentation", "orders:read"),
                Skill(202, "images_computer_vision/image_generation", "orders:write"),
            ),
        )).wire

    @query
    async def tools(self) -> str:
        return manual(origin="https://example.test", tools=(
            ExportTool("read", "Read", "orders:read", "/orders/read", (Field("order", "integer", True),)),
            ExportTool("write", "Write", "orders:write", "/orders/write"),
        )).wire


async def test_wire_exports_filter_configured_permissions(serving):
    config = '[server]\nhttp_tcp = true\n[modules]\nuse = ["oasf", "utcp"]\n'
    tokens = {"reader": Caller("test", "reader", ("orders:read",))}
    async with serving(App(Catalogue, config=config, tokens=tokens)) as (client, _):
        assert (await client.call("GET", "/catalogue/agent")).status == 401
        headers = client.bearer("reader")
        result = json.loads((await client.call("GET", "/catalogue/agent", headers=headers)).json)
        assert result["schema_version"] == "1.2.0"
        assert result["locators"] == [{"type": "url", "urls": ["https://example.test/a2a"]}]
        assert result["created_at"] == "2026-12-01T00:00:00Z"
        assert result["skills"] == [{"id": 201, "name": "images_computer_vision/image_segmentation"}]
        tools = json.loads((await client.call("GET", "/catalogue/tools", headers=headers)).json)
        assert [item["name"] for item in tools["tools"]] == ["read"]
        assert tools["tools"][0]["inputs"]["properties"]["body"]["required"] == ["order"]


@unit
class Alone:
    @query
    async def agent(self) -> str:
        return record(Agent(
            "example.test/orders", "1.0.0", "Orders", "https://example.test/a2a",
            datetime(2026, 12, 1, tzinfo=timezone.utc), ("Example",),
        )).wire


async def test_a_record_knows_its_caller_without_another_module(serving):
    config = '[server]\nhttp_tcp = true\n[modules]\nuse = ["oasf"]\n'
    tokens = {"reader": Caller("test", "reader")}
    async with serving(App(Alone, config=config, tokens=tokens)) as (client, _):
        assert (await client.call("GET", "/alone/agent", headers=client.bearer("reader"))).status == 200
