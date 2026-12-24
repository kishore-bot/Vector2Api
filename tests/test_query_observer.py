"""Value-free query diagnostics on actual app requests."""

from dataclasses import dataclass
from typing import Annotated
from uuid import uuid4

import pytest

from test_one_orm import target
from vector2 import App, Children, Db, Model, Ref, Repo, key, query, unit
from vector2.config.settings import Config, _test_database
from vector2.data.db import open_db
from vector2.data.model import meta_of
from vector2.data.query_observer import Observer
from vector2.testing import TestApp


@dataclass
class Selected:
    label: str


class SelectedRow(Model, table=f"selected_{uuid4().hex[:8]}"):
    id: int = key()
    label: str


class Observed(Model, table=f"observed_{uuid4().hex[:8]}"):
    id: int = key()
    label: str


@unit
class Search:
    db: Db

    @query(public=True)
    async def twice(self, label: str) -> int:
        first = await self.db.count(query(Observed).where(Observed.label == label))
        return first + await self.db.count(query(Observed))


    @query(public=True)
    async def by_hand(self, label: str) -> list[Selected]:
        return await self.db.sql(t"SELECT label FROM {SelectedRow} WHERE label = {label}", Selected)


def app_for(target, *units):
    token = _test_database.set(target.settings)
    try:
        return App(*units, config={})
    finally:
        _test_database.reset(token)


async def test_query_budget_counts_real_driver_statements(target, monkeypatch):
    monkeypatch.chdir(target.folder)
    async with target.open() as db:
        await db.create_tables(Observed)
        await db.add(Observed(label="sample-data"))

    async with TestApp(app_for(target, Search)) as api:
        async with api.queries(at_most=2) as seen:
            response = await api.call("Search.twice", {"label": "sample-data"})
        assert response.status == 200
        assert response.json == 2
        assert seen.count == 2
        assert all(item.startswith(f"Search.twice {target.kind} ") for item in seen.statements)
        if target.kind in {"postgres", "sqlite", "mysql"}:
            assert "WHERE <id> = ?" in seen.statements[0]
            assert "WHERE" not in seen.statements[1]
            assert "<id>" in seen.statements[1]
        assert all("sample-data" not in item and meta_of(Observed).table not in item for item in seen.statements)

        with pytest.raises(AssertionError, match="at most 1 database queries, ran 2") as refused:
            async with api.queries(at_most=1):
                response = await api.call("Search.twice", {"label": "another-value"})
                assert response.status == 200
        assert "another-value" not in str(refused.value)
        assert "Search.twice" in str(refused.value)


async def test_typed_handwritten_sql_uses_the_raw_observer_boundary(target, monkeypatch):
    if target.kind not in {"postgres", "sqlite", "mysql"}:
        pytest.skip("The backend does not run handwritten SQL.")
    monkeypatch.chdir(target.folder)
    async with target.open() as db:
        await db.create_tables(SelectedRow)
        await db.add(SelectedRow(label="value-to-omit"))
    async with TestApp(app_for(target, Search)) as api:
        async with api.queries(at_most=1) as seen:
            response = await api.call("Search.by_hand", {"label": "value-to-omit"})
        assert response.status == 200
        assert response.json == [{"label": "value-to-omit"}]
        assert seen.statements == (f"Search.by_hand {target.kind} SELECT",)


@unit
class NativeSearch:
    page = query(Observed, public=True).page(5)
    one = query(Observed, public=True).get()


async def test_native_postgres_queries_are_counted(database):
    settings = Config({"database": database}).database
    async with open_db(settings) as db:
        await db.create_tables(Observed)
        row = await db.add(Observed(label="one"))

    async with TestApp(App(NativeSearch, config={"database": database})) as api:
        async with api.queries(at_most=2) as seen:
            assert (await api.call("NativeSearch.page")).status == 200
            assert (await api.call("NativeSearch.one", {"id": row.id})).status == 200
        page, one = seen.statements
        assert page.startswith("NativeSearch.page postgres SELECT ") and "LIMIT ?" in page
        assert one.startswith("NativeSearch.one postgres SELECT ") and "WHERE <id> = ?" in one


class ObservedParent(Model, table=f"observed_parent_{uuid4().hex[:8]}"):
    id: int = key()
    label: str


class ObservedLink(Model, table=f"observed_link_{uuid4().hex[:8]}"):
    id: int = key()
    parent_id: Annotated[int, Ref(ObservedParent)]


@dataclass
class ObservedView:
    id: int
    links: Annotated[list[int], Children(ObservedLink.parent_id, only=ObservedLink.id)]


@unit
class Views:
    db: Db

    native = query(ObservedParent, public=True).get(ObservedView)

    @query(public=True)
    async def load(self, id: int) -> ObservedView:
        return await self.db.load(ObservedView, id)


async def test_native_and_python_postgres_views_are_each_one_query(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(ObservedParent, ObservedLink)
        parent = await db.add(ObservedParent(label="parent"))
        child = await db.add(ObservedLink(parent_id=parent.id))

    async with TestApp(App(Views, config={"database": database})) as api:
        for operation in ("Views.native", "Views.load"):
            async with api.queries(at_most=1) as seen:
                reply = await api.call(operation, {"id": parent.id})
            assert reply.status == 200
            assert reply.json == {"id": parent.id, "links": [child.id]}
            assert seen.count == 1
            assert seen.statements[0].startswith(f"{operation} postgres SELECT ")
            assert seen.statements[0].count("SELECT") == 2
            assert "ORDER BY" in seen.statements[0]


@unit
class Links:
    db: Db
    links: Repo[ObservedLink]

    @query(public=True)
    async def one_at_time(self) -> list[str]:
        links = await self.db.all(query(ObservedLink).order(ObservedLink.id))
        return [(await self.db.get(ObservedParent, link.parent_id, fresh=True)).label for link in links]

    @query(public=True)
    async def together(self) -> list[str]:
        links = await self.db.all(query(ObservedLink).order(ObservedLink.id))
        parents = await self.links.linked(links, ObservedLink.parent_id)
        return [parents[link.parent_id].label for link in links]


async def test_repo_linked_fits_a_budget_that_rejects_n_plus_one(target, monkeypatch):
    monkeypatch.chdir(target.folder)
    async with target.open() as db:
        await db.create_tables(ObservedParent, ObservedLink)
        for label in ("one", "two", "three"):
            parent = await db.add(ObservedParent(label=label))
            await db.add(ObservedLink(parent_id=parent.id))

    async with TestApp(app_for(target, Links)) as api:
        with pytest.raises(AssertionError, match="ran 4") as refused:
            async with api.queries(at_most=2):
                separate = await api.call("Links.one_at_time")
        assert f"3x Links.one_at_time {target.kind} " in str(refused.value)
        async with api.queries(at_most=2) as captured:
            batched = await api.call("Links.together")
        assert captured.count == 2
        assert separate.json == batched.json == ["one", "two", "three"]


def test_template_removes_identifier_and_literal_text():
    observer = Observer()
    with observer.queries(1) as seen:
        observer.native_postgres(
            "Orders.list", """SELECT "private_column" FROM "private_table" WHERE "private_column" = 'unprinted' OR id = $15""",
        )
    assert seen.statements == ("Orders.list postgres SELECT <id> FROM <id> WHERE <id> = ? OR <id> = ?",)


def test_count_retains_only_bounded_value_free_diagnostics(capsys):
    observer = Observer(log=True)
    with observer.queries(40) as seen:
        for _ in range(40):
            observer.native_postgres(
                "Orders.list", "-- secret in comment\nSELECT 'secret in literal', $1"
            )
    assert seen.count == 40
    assert seen.statements == ("Orders.list postgres SELECT",) * 32
    assert capsys.readouterr().out == "sql  Orders.list postgres SELECT\n" * 40
