"""Scenario collection, HTTP/3 assertions and test app isolation."""

from dataclasses import dataclass

import pytest

from vector2 import App, Caller, command, contract, query, unit
from vector2.testing import Reply, TestApp, expect, scenario


@dataclass
class Change:
    count: int


@unit
class Stock:
    def __init__(self):
        self.levels = {"paper/a & b": 8}

    @contract
    def reserve(self, name: str, count: int) -> int:
        self.levels[name] -= count
        return self.levels[name]


@dataclass
class Bought:
    tenant: str
    left: int


@unit
class Orders:
    stock: Stock

    @command(path="/{name}", allow="stock:write")
    async def buy(self, name: str, change: Change, caller: Caller) -> Bought:
        return Bought(caller.tenant, self.stock.reserve(name, change.count))

    @query(public=True)
    def echo(self, count: int, active: bool) -> list[int | bool]:
        return [count, active]

    @query(public=True)
    def private(self) -> int:
        return len(self.stock.levels)


@pytest.fixture
def app(tmp_path):
    settings = tmp_path / "vector.toml"
    settings.write_text("[pulse]\nenabled = true\npersist = true\nsample_every = 1\n")
    return App(
        Orders, Stock, config=settings,
        tokens={"writer": Caller("blue", permissions=("stock:write",)), "reader": Caller("green")},
    )


@scenario
async def test_scenario_uses_fixtures_and_checks_the_unit_contract(app, tmp_path):
    client = TestApp(app)
    with pytest.raises(RuntimeError, match="inactive"):
        await client.call("Orders.echo", {"count": 2, "active": True})
    async with client:
        values = {"name": "paper/a & b"}
        expect(await client.call("orders.buy", values, data={"count": 2}, token="writer")).success().equals(
            {"tenant": "blue", "left": 6},
        )
        expect(await client.call("Orders.private")).failure(500, "E_INTERNAL")
        expect(await client.call("Orders.echo", {"count": 2, "active": False})).success().equals([2, False])
    with pytest.raises(RuntimeError, match="inactive"):
        await client.call("Orders.echo", {"count": 2, "active": True})
    assert sorted(p.name for p in tmp_path.iterdir()) == ["vector.toml"]


@scenario
async def test_permissions_and_input_validation_use_the_network(app, monkeypatch):
    monkeypatch.setenv("VECTOR_TOKEN", "writer")
    async with TestApp(app) as client:
        values = {"name": "paper/a & b"}
        expect(await client.call("Orders.buy", values, data={"count": 2})).failure(401, "E_UNAUTHORIZED")
        expect(await client.call("Orders.buy", values, data={"count": 2}, token="reader")).failure(403, "E_FORBIDDEN")
        for malformed in ("1; 2", "/* fixture */", "1\x00", {"count": 2}):
            expect(await client.call("Orders.buy", values, data={"count": malformed}, token="writer")).failure(
                400, "E_VALIDATION",
            )
        expect(await client.call("Orders.buy", values, data={"count": 2}, token="writer")).success().equals(
            {"tenant": "blue", "left": 6},
        )


def test_assertion_messages_hide_response_and_expected_values():
    sensitive = "fixture-sensitive-value"
    error = Reply(403, f'{{"error":{{"code":"{sensitive}","message":"{sensitive}"}}}}'.encode())
    assert sensitive not in repr(error)
    for assert_reply in (
        lambda: expect(error).success(),
        lambda: expect(error).failure(403, "E_FORBIDDEN"),
        lambda: expect(error).equals(sensitive),
        lambda: expect(Reply(200, sensitive.encode())).equals(None),
    ):
        with pytest.raises(AssertionError) as failure:
            assert_reply()
        assert sensitive not in str(failure.value)
