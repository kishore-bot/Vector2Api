"""Values of a client that look like the language of a database, through real requests: each
one is only a value. SQLite always, PostgreSQL with VECTOR2_TEST_DB, and each server whose `[db]`
lines stand in VECTOR2_TEST_SERVERS (an empty line between two; the password of Neo4j in
VECTOR2_TEST_NEO4J_PASSWORD). Needs VECTOR2_TEST_ONLY_DB set; otherwise it is skipped."""

import os
import re
import subprocess
import sys
from typing import Annotated
from urllib.parse import urlencode

import pytest

from conftest import TCP, file_app, make_tables, own_database
from vector2 import _loop, command, query, unit

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Model, Page, Searchable, add, db, find, key, page, remove  # noqa: E402

SERVERS = [lines for lines in os.environ.get("VECTOR2_TEST_SERVERS", "").split("\n\n") if lines.strip()]


class Word(Model, table="attack_word"):
    id: int = key()
    text: Annotated[str, Searchable()]


@unit(path="/w")
class Words:
    @db
    @command(path="/put", public=True)
    def put(self, text: str) -> int:
        return add(Word(text=text)).id

    @db
    @command(path="/clear", public=True)
    def clear(self) -> None:
        remove(Word, where=[Word.id > 0])

    @db
    @query(path="/same", public=True)
    def same(self, text: str) -> list[Word]:
        return find(Word, where=[Word.text == text], order=Word.id, limit=100)

    @db
    @query(path="/holds", public=True)
    def holds(self, text: str) -> list[Word]:
        return find(Word, where=[Word.text.contains(text, case=False)], order=Word.id, limit=100)

    @db
    @query(path="/starts", public=True)
    def starts(self, text: str) -> list[Word]:
        return find(Word, where=[Word.text.starts_with(text)], order=Word.id, limit=100)

    @db
    @query(path="/words", public=True)
    def words(self, text: str) -> list[Word]:
        return find(Word, where=[Word.text.search(text)], order=Word.id, limit=100)

    @db
    @query(path="/paged", public=True)
    def paged(self, cursor: str | None = None) -> Page[Word]:
        return page(Word, order=Word.text, size=2, cursor=cursor)


HOSTILE = [
    "' OR '1'='1", "'; DROP TABLE attack_word; --", '" OR ""="', "\\", "\\' OR 1=1 --", "%", "_", "%' --", "a%_b",
    "$where", '{"$ne": null}', "`}) DETACH DELETE n //", "NEAR(a b)", "a OR b", "text:secret", '"', "*", "(", "-a",
    "a AND", "^", ":", "a:*", "!&|", "<->", "?1", "$1", "{{7*7}}", "\u202e\U0001f600", "x" * 900,
]
PLAIN = ["alpha secret", "beta", "gamma%", "delta_", "a%_b"]


class Migrate:
    def __init__(self):
        self.left = [("db.command/1", "", ["migrate"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


@pytest.mark.parametrize("kind", ["sqlite", "postgres", *range(len(SERVERS))])
async def test_a_value_is_only_a_value(kind, serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    if kind == "sqlite":
        module, lines = "sqlite", f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/words.db"\n'
    elif kind == "postgres":
        _, lines = own_database("v2_injection_test")
        if lines is None:
            pytest.skip("VECTOR2_TEST_DB is not set")
        module, lines = "postgres", "[db]\n" + lines.removeprefix("[db]\n")
    else:
        module, lines = re.search(r'kind = "(\w+)"', SERVERS[kind])[1], "[db]\n" + SERVERS[kind]
        if module == "neo4j":
            secrets = [sys.executable, "-m", "vector2", "secrets"]
            password = os.environ["VECTOR2_TEST_NEO4J_PASSWORD"]
            for words, given in ((["init"], None), (["set", "db.password"], password)):
                subprocess.run([*secrets, *words, "--flavor", "dev"], check=True, text=True, input=given, capture_output=True)
    app = file_app(tmp_path, f'{TCP}[modules]\nuse = ["db", "{module}"]\n{lines}\n', Words)
    await _loop._command(app, Migrate(), str(tmp_path), "dev")
    async with serving(app) as (client, _):
        async def get(path, **given):
            return await client.call("GET", f"/w/{path}?{urlencode(given)}")

        assert (await client.call("POST", "/w/clear")).status in (200, 204)
        for text in PLAIN:
            assert (await client.call("POST", f"/w/put?{urlencode({'text': text})}")).status == 200
        everything = len(PLAIN)
        for text in HOSTILE:
            for path in ["same", "holds", "starts", "words"]:
                reply = await get(path, text=text)
                # Found or not, or a text that is too long to search: never another error.
                assert reply.status in (200, 422), (path, text[:40], reply.status, reply.body)
                if reply.status == 200 and path != "words":
                    assert all(text.lower() in row["text"].lower() for row in reply.json), (path, text, reply.body)
        assert [row["text"] for row in (await get("holds", text="%")).json] == ["gamma%", "a%_b"]
        assert [row["text"] for row in (await get("holds", text="_")).json] == ["delta_", "a%_b"]
        assert len((await get("same", text="' OR '1'='1")).json) == 0
        # A page cursor that the client made up finds nothing outside the list.
        first = (await get("paged")).json
        for cursor in ["x", "AAAA", first["next"][:-2], first["next"] + "AA", "W251bGxd", "WyInIE9SIDE9MSAtLSIsMV0"]:
            reply = await get("paged", cursor=cursor)
            assert reply.status in (200, 422) and (reply.status != 200 or len(reply.json["items"]) <= 2), (cursor, reply.body)
        assert len((await get("holds", text="")).json) == everything
        # A NUL, which PostgreSQL cannot keep, is an answer about the input.
        for path in ["same", "holds", "words"]:
            reply = await get(path, text="a\x00b")
            assert reply.status in (200, 422), (path, reply.status, reply.body)
        assert (await client.call("POST", "/w/put?text=a%00b")).status in (200, 422)
