"""The typed A2UI builder through its normal module call."""

import json
import os

import pytest

if not os.environ.get("VECTOR2_TEST_EXPERIMENTAL"):
    pytest.skip("the experimental protocol modules are not installed", allow_module_level=True)

from vector2 import App, Invalid, query, unit  # noqa: E402
from vector2.a2ui import Button, Column, Text, surface  # noqa: E402


@unit
class Preview:
    @query(public=True)
    def good(self) -> str:
        return surface("orders", (
            Column("root", ("read_button",)),
            Button("read_button", "Orders", "read"),
        ), operations=("read",)).wire

    @query(public=True)
    def invalid(self) -> bool:
        try:
            surface("orders", (Text("root", "hello"), Text("other", "stray")))
        except Invalid:
            return True
        return False


async def test_surface_joins_a_bounded_tree(serving):
    config = '[server]\nhttp_tcp = true\n[modules]\nuse = ["a2ui"]\n'
    async with serving(App(Preview, config=config)) as (client, _):
        good = await client.call("GET", "/preview/good")
        assert good.status == 200
        made = json.loads(good.json)
        by_id = {node["id"]: node for node in made["createSurface"]["components"]}
        button = by_id[by_id["root"]["children"][0]]
        assert by_id[button["child"]]["text"] == "Orders"
        assert button["action"] == {"event": {"name": "read"}}
        assert (await client.call("GET", "/preview/invalid")).json is True
