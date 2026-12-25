"""The SQL text of a kind of query is kept. It must be the text that a new build gives, with its values."""

import random

import pytest

from test_one_orm import tenant_of
from vector2 import Caller, Given, Model, key, query, unscoped
from vector2.config.settings import Config
from vector2.data import texts
from vector2.data.db import _places, _scoped_select, open_db
from vector2.data.model import Deleted, meta_of
from vector2.data.select import Select
from vector2.data.soft import with_deleted


class KeptNote(Model, tenant=True, table="kept_notes"):
    id: int = key()
    tenant_id: str
    title: str
    stars: int
    due: int | None = None


class KeptOther(Model, table="kept_others"):
    id: int = key()
    title: str
    stars: int
    due: int | None = None


class KeptGone(Model, table="kept_gone"):
    id: int = key()
    title: str
    deleted_at: Deleted = None


@pytest.fixture(autouse=True)
def empty(monkeypatch):
    kept = {}
    monkeypatch.setattr(texts, "_texts", kept)
    return kept


def plain(select, kind, most, parts):
    """The text and values without the store."""
    values = []
    place = _places(values)
    if kind == "rows":
        return select.rows_sql(place, most), values
    return (select.count_sql(place) if kind == "count" else select.counts_sql(place, parts)), values


def kept(select, kind, most, parts):
    if kind == "rows":
        return texts.sql_of(_places, kind, select, lambda place: select.rows_sql(place, most), last=(most,))
    if kind == "count":
        return texts.sql_of(_places, kind, select, select.count_sql)
    return texts.sql_of(_places, kind, select, lambda place: select.counts_sql(place, parts), parts=parts)


def condition(rng, model, depth=0):
    n = rng.randrange(1000)
    made = [
        lambda: model.stars == n, lambda: model.stars != n, lambda: model.stars > n, lambda: model.stars <= n,
        lambda: model.due == None, lambda: model.due != None, lambda: model.due != n, lambda: model.due == n,  # noqa: E711
        lambda: model.id.in_(range(rng.randrange(4))), lambda: model.title == f"t{n}",
        lambda: model.title.contains(f"%_{n}"), lambda: model.title.starts_with(f"\\{n}"),
        lambda: model.title.icontains(f"{n}"), lambda: model.title.istarts_with(f"{n}"),
    ]
    if depth < 3:
        made += [
            lambda: condition(rng, model, depth + 1) & condition(rng, model, depth + 1),
            lambda: condition(rng, model, depth + 1) | condition(rng, model, depth + 1),
            lambda: ~condition(rng, model, depth + 1),
        ] * 2
    return rng.choice(made)()


def test_a_kept_text_is_the_text_of_a_new_build(monkeypatch, empty):
    monkeypatch.setattr(texts, "MOST_TEXTS", 100_000)
    rng = random.Random(7)
    asked = 0
    for _ in range(20_000):
        model = rng.choice([KeptNote, KeptOther])
        select = Select(model).where(*(condition(rng, model, rng.randrange(4)) for _ in range(rng.randrange(3))))
        for column in rng.sample([model.stars, model.due, model.id], rng.randrange(3)):
            select = select.order(column.desc() if rng.random() < 0.5 else column)
        select = _scoped_select(select, meta_of(model), rng.choice([None, "a", "b"]) if model is KeptNote else None)
        kind = rng.choice(["rows", "count", "counts"])
        if kind == "rows":
            select = rng.choice([select, select, select.lock(), select.lock(nowait=True), select.lock(skip_locked=True)])
        parts = tuple(condition(rng, model, 2) for _ in range(rng.randrange(1, 4)))
        most = rng.randrange(1, 50)
        before = len(empty)
        assert kept(select, kind, most, parts) == plain(select, kind, most, parts)
        asked += len(empty) == before
    # The comparison above means something only when many texts came from the store.
    assert asked > 5_000 and len(empty) > 500


def test_the_text_is_built_once_and_the_values_are_new(empty):
    def never(place):
        raise AssertionError("built again")

    first = Select(KeptNote).where(KeptNote.tenant_id == "a", KeptNote.stars == 1)
    second = Select(KeptNote).where(KeptNote.tenant_id == "b", KeptNote.stars == 2)
    sql, values = texts.sql_of(_places, "count", first, first.count_sql)
    assert values == ["a", 1]
    again, others = texts.sql_of(_places, "count", second, never)
    assert (again, others) == (sql, ["b", 2]) and values == ["a", 1]
    # Another kind of query, None instead of a value, and a lock are other texts.
    for other in (
        Select(KeptNote).where(KeptNote.tenant_id == "a"),
        Select(KeptNote).where(KeptNote.stars == 1, KeptNote.tenant_id == "a"),
        Select(KeptNote).where(KeptNote.tenant_id == "a", KeptNote.stars != 1),
        Select(KeptNote).where((KeptNote.tenant_id == "a") | (KeptNote.stars == 1)),
        Select(KeptNote).where(KeptNote.tenant_id == "a", KeptNote.stars == 1).lock(),
    ):
        with pytest.raises(AssertionError, match="built again"):
            texts.sql_of(_places, "count", other, never)


def test_a_placeholder_is_refused_also_when_the_text_is_kept(empty):
    known = Select(KeptNote).where(KeptNote.title == "a")
    texts.sql_of(_places, "count", known, known.count_sql)
    for value, words in ((Given, "Given"), (Caller.tenant, "Caller.tenant")):
        wrong = Select(KeptNote).where(KeptNote.title == value)
        for _ in range(2):
            with pytest.raises(TypeError, match=words):
                texts.sql_of(_places, "count", wrong, wrong.count_sql)
    assert len(empty) == 1


def test_the_store_has_a_limit_and_keeps_no_text_that_does_not_fit(empty, monkeypatch):
    monkeypatch.setattr(texts, "MOST_TEXTS", 3)
    for n in range(1, 10):
        select = Select(KeptOther).where(*(KeptOther.stars == i for i in range(n)))
        for _ in range(2):
            sql, values = texts.sql_of(_places, "count", select, select.count_sql)
            assert values == list(range(n)) and sql.count("$") == n
        assert len(empty) <= 3
    long = Select(KeptOther).where(*(KeptOther.stars == i for i in range(300)))
    size = dict(empty)
    assert len(texts.sql_of(_places, "count", long, long.count_sql)[0]) > texts.LONGEST and empty == size
    # An outline with other values than its text is a mistake of ours. It is never kept.
    empty.clear()
    select = Select(KeptOther).where(KeptOther.stars == 5)
    sql, values = texts.sql_of(_places, "count", select, lambda place: f"SELECT {place(6)}")
    assert (sql, values, empty) == ("SELECT $1", [6], {})


async def test_tenants_and_deleted_rows_do_not_mix_on_a_real_database(database, empty):
    async with open_db(Config({"database": database}).database) as db:
        with unscoped():
            await db.create_tables(KeptNote, KeptGone)
        for tenant, stars in (("blue", 1), ("green", 2), ("blue", 3)):
            with tenant_of(tenant):
                await db.add(KeptNote(title=tenant, stars=stars))
        gone = await db.add(KeptGone(title="gone"))
        await db.add(KeptGone(title="here"))
        await db.delete(gone)

        async def read(low):
            some = query(KeptNote).where(KeptNote.stars >= low).order(KeptNote.id)
            rows = [note.stars for note in await db.all(some)]
            return rows, await db.count(some), await db.counts(some, KeptNote.stars == 3)

        for _ in range(3):
            with tenant_of("blue"):
                assert await read(1) == ([1, 3], 2, [2, 1])
                assert await read(2) == ([3], 1, [1, 1])
            with tenant_of("green"):
                assert await read(1) == ([2], 1, [1, 0])
                assert await read(3) == ([], 0, [0, 0])
            with unscoped():
                assert await read(1) == ([1, 2, 3], 3, [3, 1])
            assert [row.title for row in await db.all(KeptGone)] == ["here"]
            with with_deleted():
                assert await db.count(KeptGone) == 2
            assert await db.count(KeptGone) == 1
        # Rows, count and counts, each with and without a tenant, and the three of the other model.
        assert len(empty) == 9
