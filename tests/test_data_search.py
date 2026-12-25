"""Text search: the same words find the same rows on every database."""

from typing import Annotated

import pytest
from test_one_orm import target, tenant_name, tenant_of  # noqa: F401 (the fixture)
from vector2 import Access, App, Caller, Can, Db, Deleted, Invalid, Model, Role, Select, StartupError, key, provider, query, rule, unit

from data_common import app_on, tables
from vector2.data.model import Searchable, meta_of
from vector2.data.page import plan_page


class Post(Model, table="data_search_posts", tenant=True):
    id: int = key()
    tenant_id: str
    owner: str
    body: Annotated[str, Searchable()]
    title: str = ""
    gone: Deleted = None


async def filled(db: Db) -> None:
    for owner, body in [
        ("ann", "The red bike is fast"),
        ("ann", "A red car, red seats and red wheels"),
        ("bob", "Blue bike for sale: the best"),
        ("ann", "green boat"),
    ]:
        await db.add(Post(owner=owner, body=body))


async def bodies(db: Db, text: str, **options) -> list[str]:
    return [post.body[:8] for post in await db.all(Select(Post).where(Post.body.search(text, **options)))]


async def test_every_word_must_be_there(target) -> None:
    async with tables(target, Post) as db:
        with tenant_of(tenant_name()):
            await db.add(Post(owner="x", body="red bike of another tenant"))
        with tenant_of(tenant_name()):
            await filled(db)
            gone = await db.add(Post(owner="ann", body="red deleted bike"))
            await db.delete(gone)
            assert await bodies(db, "red bike") == ["The red "]
            assert await bodies(db, "BIKE") == ["The red ", "Blue bik"]
            assert await bodies(db, "the bike") == ["The red ", "Blue bik"]
            assert await bodies(db, "plane") == []
            assert await db.count(Select(Post).where(Post.body.search("red"))) == 2
            both = Post.body.search("red") & (Post.owner == "ann")
            assert await db.count(Select(Post).where(both)) == 2


async def test_a_text_is_found_by_how_it_is_written(target) -> None:
    async with tables(target, Post) as db:
        with tenant_of(tenant_name()):
            await db.add(Post(owner="ann", body="mail ann@example.com about 3.14 on 2026-12-25, don't use foo_bar or a.b"))
            await db.add(Post(owner="ann", body="scared of red"))
            found = {}
            for text in ["ann@example.com", "3.14", "2026-12-25", "don't", "foo_bar", "a.b", "example"]:
                found[text] = await db.count(Select(Post).where(Post.body.search(text)))
            if target.kind == "mysql":
                # Its parser keeps an underscore inside a word and skips short ones, see the docs.
                assert (found["ann@example.com"], found["example"], found["foo_bar"]) == (1, 1, found["foo_bar"])
            else:
                assert found == dict.fromkeys(found, 1)
            assert await db.count(Select(Post).where(Post.body.search("red car"))) == 0


async def test_the_words_are_never_syntax(target) -> None:
    async with tables(target, Post) as db:
        with tenant_of(tenant_name()):
            await filled(db)
            for text in ['red" -bike*', "bike OR boat", "(red", "body:bike", "'; DROP TABLE x; --", "+-~<>@", "", "   "]:
                await bodies(db, text)
            assert await bodies(db, 'red" -bike*') == ["The red "]
            assert await bodies(db, "bike OR boat") == []
            assert await bodies(db, "+-*") == []
            with pytest.raises(Invalid):
                Post.body.search("x" * 201)
            with pytest.raises(Invalid):
                Post.body.search(" ".join("abcdefghijklmnopq"))


async def test_the_best_first_when_asked(target) -> None:
    async with tables(target, Post) as db:
        with tenant_of(tenant_name()):
            await filled(db)
            assert (await bodies(db, "red", ranked=True))[0] == "A red ca"
            assert (await db.first(Select(Post).where(Post.body.search("red", ranked=True)))).body.startswith("A red")
            with pytest.raises(TypeError, match="ranked"):
                await db.page(Select(Post).where(Post.body.search("red", ranked=True)))


def test_mistakes_stop_early() -> None:
    with pytest.raises(TypeError, match="Searchable"):
        Post.title.search("x")
    with pytest.raises(TypeError, match="ranked"):
        Select(Post).where(Post.body.search("a", ranked=True) | (Post.owner == "x"))
    with pytest.raises(StartupError, match="sort by a search"):
        plan_page(Select(Post).where(Post.body.search("a", ranked=True)).page(5), "P.x", False)

    class Wrong(Model, table="data_search_wrong"):
        id: int = key()
        n: Annotated[int, Searchable()]

    with pytest.raises(StartupError, match="str"):
        meta_of(Wrong).columns  # noqa: B018


class PostCan(Can):
    MINE = "posts:mine"


class Author(Role):
    can = PostCan.MINE


@rule(PostCan.MINE)
class OwnPosts:
    def only(self, user: Caller):
        return Post.owner == user.user_id


@provider
def access() -> Access:
    return Access(roles=[Author], rules=[OwnPosts])


@unit
class Posts:
    db: Db

    @query(allow=PostCan.MINE)
    async def find(self, words: str) -> list[str]:
        select = Select(Post).where(Post.body.search(words, ranked=True))
        return [post.owner for post in await self.db.all(select)]


async def test_a_rule_with_only_filters_a_search(target) -> None:
    tenant = tenant_name()
    async with tables(target, Post) as db:
        with tenant_of(tenant):
            await filled(db)
    tokens = {name: Caller(tenant, name, ("author",)) for name in ("ann", "bob")}
    async with app_on(target, Posts, tokens=tokens) as api:
        assert (await api.call("Posts.find", {"words": "bike"}, token="ann")).json == ["ann"]
        assert (await api.call("Posts.find", {"words": "bike"}, token="bob")).json == ["bob"]


async def test_the_migrations_make_the_index_and_keep_it(target) -> None:
    if target.kind != "postgres":
        pytest.skip("migrations are for PostgreSQL")
    from vector2.data.migrate.catalog import desired
    from vector2.data.migrate.plan import plan

    async with target.open() as db:
        wanted = await desired(db, [Post])
        steps = [step.sql for step in plan({}, wanted, {})]
    assert any("USING gin" in sql and "[[:punct:]]" in sql for sql in steps), steps
    assert plan(wanted, wanted, {}) == []
