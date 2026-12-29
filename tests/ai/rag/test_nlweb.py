"""NLWeb `/ask` over the documents of rag: off by default, only with `rag:search`,
and only the documents of the asker's tenant. VECTOR2_TEST_RAG_DB as for rag."""

import asyncio
import os
import uuid

import pytest

from vector2 import App, Caller

from library import Library, config
from provider import provider
from test_rag import _post, upload

DATABASE = os.environ.get("VECTOR2_TEST_RAG_DB")
pytestmark = pytest.mark.skipif(not DATABASE, reason="VECTOR2_TEST_RAG_DB is not set")

TOKENS = {
    "acme": Caller("acme", "u1", ("rag:search",)),
    "globex": Caller("globex", "u2", ("rag:search",)),
    "ordinary": Caller("acme", "u3"),
}


def question(word: str) -> dict:
    return {"query": {"text": word}, "meta": {"version": "0.55"}}


async def test_ask_is_off_until_it_is_enabled():
    with provider() as (_, base):
        app = App(Library, tokens=TOKENS, config=config(DATABASE, base, ', "nlweb"'))
        async with app.serve(port=0) as server:
            status, _ = await asyncio.to_thread(_post, f"{server.url}/ask", "acme", question("x"))
            assert status == 404


async def test_ask_needs_the_permission_and_reads_one_tenant():
    with provider() as (_, base):
        settings = config(DATABASE, base, ', "nlweb"', "[nlweb]\nenabled = true\n")
        app = App(Library, tokens=TOKENS, config=settings)
        async with app.serve(port=0) as server:
            async def post(path: str, token: str | None, body: dict):
                return await asyncio.to_thread(_post, f"{server.url}{path}", token, body)

            word = uuid.uuid4().hex
            document = f"doc-{word}"
            await post("/library/upload", "acme", upload(document, f"The secret is {word}."))
            assert (await post("/ask", None, question(word)))[0] == 401
            assert (await post("/ask", "nobody", question(word)))[0] == 401
            assert (await post("/ask", "ordinary", question(word)))[0] == 403
            status, mine = await post("/ask", "acme", question(word))
            assert status == 200 and any(word in one["text"] for one in mine["results"])
            status, theirs = await post("/ask", "globex", question(word))
            assert status == 200 and word not in str(theirs)
