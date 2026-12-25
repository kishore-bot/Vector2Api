"""`db.save_by`: insert or update by a unique key, on every database."""

import asyncio
from typing import Annotated

import pytest
from test_one_orm import target, tenant_name, tenant_of  # noqa: F401 (the fixture)
from vector2 import (
    Access, App, Caller, Can, Conflict, DatabaseError, Db, Deleted, Invalid, Model, NotFound, Ref, Role,
    Unique, command, key, provider, rule, unit, version,
)

from data_common import app_on, tables
from vector2.data.repo import Repo
from vector2.data.soft import with_deleted


class Shop(Model, table="data_shops", tenant=True):
    id: int = key()
    tenant_id: str
    name: str


class Stock(Model, table="data_stocks", tenant=True, unique=[("shop_id", "code")]):
    id: int = key()
    tenant_id: str
    shop_id: Annotated[int, Ref(Shop)]
    code: str
    amount: int = 0
    owner: str = "ann"
    edits: int = version()
    gone: Deleted = None


class Word(Model, table="data_words", tenant=True):
    id: int = key()
    tenant_id: str
    text: Annotated[str, Unique()]
    seen: int = 0


class Domain(Model, table="data_domains", tenant=True):
    id: int = key()
    tenant_id: str
    host: Annotated[str, Unique(across_tenants=True)]
    title: str


MODELS = (Shop, Stock, Word, Domain)


async def shop_of(db: Db, name: str = "s") -> Shop:
    return await db.add(Shop(name=name))


async def test_it_adds_then_changes_the_same_row(target) -> None:
    async with tables(target, *MODELS) as db:
        with tenant_of(tenant_name()):
            shop = await shop_of(db)
            first = await db.save_by(Stock(shop_id=shop.id, code="a", amount=1), Stock.shop_id, Stock.code)
            again = await db.save_by(Stock(shop_id=shop.id, code="a", amount=5), Stock.code, Stock.shop_id)
            other = await db.save_by(Stock(shop_id=shop.id, code="b"), Stock.shop_id, Stock.code)
            assert (again.id, again.amount, first.edits, again.edits) == (first.id, 5, 1, 2)
            assert other.id != first.id and await db.count(Stock) == 2
            word = await db.save_by(Word(text="hi", seen=1), Word.text)
            assert (await db.save_by(Word(text="hi", seen=2), Word.text)).id == word.id
            assert [w.seen for w in await db.all(Word)] == [2]


async def test_a_version_that_was_read_must_still_hold(target) -> None:
    async with tables(target, *MODELS) as db:
        with tenant_of(tenant_name()):
            shop = await shop_of(db)
            read = await db.save_by(Stock(shop_id=shop.id, code="a", amount=1), Stock.shop_id, Stock.code)
            await db.update(read, amount=2)
            stale = Stock(shop_id=shop.id, code="a", amount=9, edits=read.edits)
            with pytest.raises(Conflict):
                await db.save_by(stale, Stock.shop_id, Stock.code)
            assert (await db.get(Stock, read.id)).amount == 2
            fresh = Stock(shop_id=shop.id, code="a", amount=9, edits=read.edits + 1)
            assert (await db.save_by(fresh, Stock.shop_id, Stock.code)).amount == 9


async def test_it_never_touches_another_tenants_row(target) -> None:
    async with tables(target, *MODELS) as db:
        one, two = tenant_name(), tenant_name()
        host = f"{one}.example.com"
        with tenant_of(one):
            shop = await shop_of(db)
            mine = await db.save_by(Stock(shop_id=shop.id, code="a", amount=1), Stock.shop_id, Stock.code)
            await db.save_by(Word(text="w", seen=1), Word.text)
            await db.save_by(Domain(host=host, title="one"), Domain.host)
        with tenant_of(two):
            # A reference to a row of another tenant is no reference.
            with pytest.raises(NotFound):
                await db.save_by(Stock(shop_id=shop.id, code="a", amount=50), Stock.shop_id, Stock.code)
            await db.save_by(Word(text="w", seen=7), Word.text)
            with pytest.raises(Conflict):
                await db.save_by(Domain(host=host, title="stolen"), Domain.host)
            assert await db.count(Domain) == 0
        with tenant_of(one):
            assert (await db.get(Stock, mine.id)).amount == 1
            assert [w.seen for w in await db.all(Word)] == [1]
            assert [d.title for d in await db.all(Domain)] == ["one"]


async def test_a_deleted_row_is_not_touched_or_revived(target) -> None:
    async with tables(target, *MODELS) as db:
        with tenant_of(tenant_name()):
            shop = await shop_of(db)
            row = await db.save_by(Stock(shop_id=shop.id, code="a", amount=1), Stock.shop_id, Stock.code)
            await db.delete(row)
            with pytest.raises(Conflict):
                await db.save_by(Stock(shop_id=shop.id, code="a", amount=8), Stock.shop_id, Stock.code)
            with with_deleted():
                kept = await db.get(Stock, row.id)
            assert kept.amount == 1 and kept.gone is not None


async def test_a_deleted_row_is_a_conflict_inside_a_transaction_too(target) -> None:
    async with tables(target, *MODELS) as db:
        with tenant_of(tenant_name()):
            shop = await shop_of(db)
            row = await db.save_by(Stock(shop_id=shop.id, code="a"), Stock.shop_id, Stock.code)
            await db.delete(row)
            with pytest.raises(Conflict):
                async with db.transaction():
                    await db.save_by(Stock(shop_id=shop.id, code="a"), Stock.shop_id, Stock.code)


async def test_two_at_the_same_moment_give_one_row(target) -> None:
    async with tables(target, *MODELS):
        pass
    tenant = tenant_name()

    async def save(seen: int) -> int:
        async with target.open() as db:
            with tenant_of(tenant):
                return (await db.save_by(Word(text="race", seen=seen), Word.text)).id

    for _ in range(3):
        ids = await asyncio.gather(*(save(n) for n in range(6)))
        assert len(set(ids)) == 1
    async with target.open() as db:
        with tenant_of(tenant):
            assert await db.count(Word) == 1


async def test_in_a_transaction(target) -> None:
    async with tables(target, *MODELS) as db:
        with tenant_of(tenant_name()):
            await db.save_by(Word(text="t", seen=1), Word.text)
            async with db.transaction():
                await db.save_by(Word(text="t", seen=2), Word.text)
                await db.save_by(Word(text="u", seen=3), Word.text)
            assert sorted(w.seen for w in await db.all(Word)) == [2, 3]


async def test_what_is_not_a_unique_key_is_refused(tmp_path) -> None:
    from test_one_orm import DatabaseSettings, Target

    target = Target("sqlite", DatabaseSettings(name="s.db", kind="sqlite"), tmp_path, str(tmp_path))
    async with tables(target, *MODELS) as db:
        with tenant_of("acme"):
            row = Stock(shop_id=1, code="a")
            for columns in [(), (Stock.code,), (Stock.shop_id,), (Stock.id,), (Stock.shop_id, Stock.code, Stock.amount)]:
                with pytest.raises(TypeError, match="unique"):
                    await db.save_by(row, *columns)
            with pytest.raises(TypeError, match="unique|belong"):
                await db.save_by(row, Word.text)
            with pytest.raises(Invalid):
                await db.save_by(Word(text=None), Word.text)
            repo = Repo[Word]()
            repo.db = db
            assert (await repo.save_by(Word(text="r"), Word.text)).id


class WordCan(Can):
    MINE = "words:mine"


class Writer(Role):
    can = WordCan.MINE


@rule(WordCan.MINE)
class OwnWords:
    def only(self, user: Caller):
        return Word.seen == 1


@provider
def access() -> Access:
    return Access(roles=[Writer], rules=[OwnWords])


@unit
class Words:
    db: Db

    @command(path="/words", allow=WordCan.MINE)
    async def save(self) -> str:
        await self.db.save_by(Word(text="only", seen=1), Word.text)
        return "saved"


async def test_a_rule_with_only_refuses_it(target) -> None:
    tenant = tenant_name()
    async with tables(target, *MODELS) as db:
        with tenant_of(tenant):
            await db.add(Word(text="only", seen=2))
    async with app_on(target, Words, tokens={"ann": Caller(tenant, "ann", ("writer",))}) as api:
        reply = await api.call("Words.save", token="ann")
        assert reply.status == 500
    async with target.open() as db:
        with tenant_of(tenant):
            assert [w.seen for w in await db.all(Word)] == [2]
