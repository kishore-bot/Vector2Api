"""`vector2.testing.Client` with `headers=`: a cookie round trip and `/mcp`,
and never a token.

Needs the modules `testing`, `mcp`."""

import subprocess
import sys
from dataclasses import dataclass

import pytest

pytest.importorskip("vector2.testing")

from conftest import file_app  # noqa: E402
from vector2 import Caller, CookieSession, command, query, unit  # noqa: E402
from vector2.errors import Invalid, NotFound  # noqa: E402
from vector2.testing import Client, caller  # noqa: E402

CONFIG = """[modules]
use = ["testing", "mcp"]
[mcp]
tools = ["Shop.get"]
"""


@dataclass
class Cart:
    items: list[int]


@unit
class Shop:
    @command(path="/add/{item}", public=True)
    async def add(self, item: int, cart: CookieSession[Cart]) -> list[int]:
        now = cart.data or Cart([])
        cart.save(Cart([*now.items, item]))
        return cart.data.items

    @query(path="/see", public=True)
    async def see(self, cart: CookieSession[Cart]) -> list[int]:
        return cart.data.items if cart.data else []

    @query(allow="orders")
    async def get(self, order: int) -> int:
        """One order."""
        return order


def app(folder):
    (folder / "vector.toml").write_text("", encoding="utf-8")
    for words, value in ((["init"], ""), (["set", "session.key"], "0123456789abcdef0123456789abcdef")):
        done = subprocess.run([sys.executable, "-m", "vector2", "secrets", *words, "--flavor", "dev"],
                              cwd=folder, input=value, capture_output=True, text=True, timeout=60)
        assert done.returncode == 0, (words, done.stderr)
    return file_app(folder, CONFIG, Shop, tokens={"unused": Caller("shop", "ann", [])})


HEADERS = {"accept": "application/json, text/event-stream", "mcp-protocol-version": "2025-11-25"}
LIST = {"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}


async def test_a_cookie_of_one_answer_is_sent_with_the_next_request(tmp_path):
    async with Client(app(tmp_path)) as client:
        first = await client.post("/shop/add/7")
        assert first.status == 200, first.body
        cookie = first.header("Set-Cookie")[0].split(";")[0]
        assert (await client.get("/shop/see", headers={"Cookie": cookie})).json == [7]
        assert (await client.get("/shop/see")).json == []
        assert (await client.post("/shop/add/8", headers={"cookie": cookie})).json == [7, 8]


async def test_mcp_is_tested_with_a_caller_and_refuses_without_one(tmp_path):
    async with Client(app(tmp_path)) as client:
        ann = caller("ann", tenant="shop", allow=["orders"])
        listed = await client.post("/mcp", json=LIST, headers=HEADERS, caller=ann)
        assert listed.status == 200, listed.body
        assert [one["name"] for one in listed.json["result"]["tools"]] == ["Shop.get"]
        other = await client.post("/mcp", json=LIST, headers=HEADERS, caller=caller("bob", tenant="shop"))
        assert other.json["result"]["tools"] == [], other.body
        assert (await client.post("/mcp", json=LIST, headers=HEADERS)).status == 401
        with pytest.raises(NotFound, match="no route answers"):
            await client.post("/nothing", json={}, headers=HEADERS)


@pytest.mark.parametrize("path", ["/shop/see", "/mcp", "/nothing"])
@pytest.mark.parametrize("name", ["authorization", "AuthoriZation"])
async def test_a_token_is_refused_in_any_case(tmp_path, path, name):
    async with Client(app(tmp_path)) as client:
        with pytest.raises(Invalid, match="caller="):
            await client.post(path, headers={name: "Bearer x"})
