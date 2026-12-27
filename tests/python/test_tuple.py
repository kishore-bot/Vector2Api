"""`tuple[X, ...]` and `tuple[X, Y]`: they are checked, built as tuples and
described in OpenAPI."""

from dataclasses import dataclass

from vector2 import App, command, query, unit


@dataclass
class Pair:
    many: tuple[int, ...]
    two: tuple[int, str]


@unit
class Pairs:
    @command(public=True)
    async def both(self, pair: Pair) -> str:
        return f"{type(pair.many).__name__} {type(pair.two).__name__} {pair.two[1]}"

    @query(public=True)
    async def made(self) -> tuple[int, str]:
        return 1, "a"


CONFIG = '[server]\nhttp_tcp = true\n[modules]\nuse = ["openapi"]\n'


async def test_each_place_is_checked_and_arrives_as_a_tuple(serving):
    async with serving(App(Pairs, config=CONFIG)) as (client, _):
        good = {"many": [1, 2, 3], "two": [1, "a"]}
        assert (await client.call("POST", "/pairs/both", good)).json == "tuple tuple a"
        for wrong in ([1], [1, "a", 2], ["a", 1]):
            assert (await client.call("POST", "/pairs/both", {**good, "two": wrong})).status == 400, wrong
        assert (await client.call("GET", "/pairs/made")).json == [1, "a"]
        document = (await client.call("GET", "/openapi.json")).text
        assert "prefixItems" in document
