"""GraphQL under attack: documents that grow or never end, and floods of subscriptions on a
socket. Needs the module `graphql` installed and VECTOR2_TEST_GRAPHQL set; otherwise it is
skipped."""

import asyncio
import json
import os

import pytest

if not os.environ.get("VECTOR2_TEST_GRAPHQL"):
    pytest.skip("VECTOR2_TEST_GRAPHQL is not set", allow_module_level=True)

from test_module_graphql import ENDED, RUNS, app, ask, ended, line  # noqa: E402

DOUBLING = "{...f0} " + " ".join(f"fragment f{n} on Query {{...f{n + 1} ...f{n + 1}}}" for n in range(30))
DOUBLING += " fragment f30 on Query {secureMine}"
HOSTILE = {
    "a fragment in itself": "{...a} fragment a on Query {...a}",
    "fragments in a circle": "{...a} fragment a on Query {...b} fragment b on Query {...a}",
    "fragments that double": DOUBLING,
    "deep selections": "{a" * 3000 + "}" * 3000,
    "deep inline": "{" + "... on Query {" * 900 + "secureMine" + "}" * 901,
    "deep value": "{secureLimited(n: " + "[" * 3000 + "1" + "]" * 3000 + ")}",
    "deep type": "query($a: " + "[" * 3000 + "Int" + "]" * 3000 + ") {secureMine}",
    "many aliases": "{" + " ".join(f"a{n}: secureMine" for n in range(600)) + "}",
    "many routes": "mutation {" + " ".join(f"a{n}: secureBuy" for n in range(21)) + "}",
    "many tokens": "{" + " secureMine" * 5000 + "}",
    "long document": "{secureMine}" + " " * 70_000,
}


async def test_a_hostile_document_runs_nothing(serving):
    async with serving(app()) as (client, _):
        RUNS.clear()
        for name, text in HOSTILE.items():
            reply = await ask(client, text, "reader")
            assert reply.status in (200, 400, 413, 422) and "errors" in reply.json, (name, reply.status, reply.body)
            assert not (reply.json.get("data") or {}), (name, reply.body)
        for body in [[{"query": "mutation { secureBuy }"}], {"query": "{secureMine}", "variables": []}]:
            reply = await client.call("POST", "/graphql", body, client.bearer("reader"))
            assert reply.status in (400, 413, 422), (body, reply.status, reply.body)
        deep = '{"query":"{secureMine}","variables":{"a":' + "[" * 20_000 + "]" * 20_000 + "}}"
        # A variable that no operation declares is not looked into.
        reply = await client.call("POST", "/graphql", deep, client.bearer("reader"))
        assert reply.status in (200, 400, 413, 422), (reply.status, reply.body)
        assert RUNS == []
        assert (await ask(client, "{secureMine}", "reader")).json == {"data": {"secureMine": "acme"}}


async def test_a_flood_of_subscriptions_leaves_no_handler_behind(serving):
    async with serving(app()) as (client, _):
        ENDED.clear()
        async with line(client) as one:
            for number in range(200):
                one.start(str(number), f'subscription {{ feedSilent(name: "flood{number}") }}')
                one.say(id=str(number), type="complete")
            one.start("last", 'subscription { feedMoved(id: 1) { status } }')
            said = await one.hear()
            assert said["id"] == "last" and said["type"] == "next", said
        async with line(client) as one:
            one.start("1", 'subscription { feedSilent(name: "open") }')
            await asyncio.sleep(0.2)
        assert await ended("open")
        # One address holds a sixteenth of the sockets of a worker, no more.
        open_ = []
        try:
            for _ in range(5):
                made = line(client, init=False)
                socket_ = await made.__aenter__()
                open_.append((made, socket_))
            assert [one.sock.status for _, one in open_] == [101, 101, 101, 101, 429], [o.sock.status for _, o in open_]
        finally:
            for made, _ in open_:
                await made.__aexit__(None, None, None)
