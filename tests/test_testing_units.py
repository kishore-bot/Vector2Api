"""Unit tests that need a Db or another unit. Each rule has a test that fails before its fix (the red run is in
docs/project/records/P81.md)."""

from typing import Protocol

import pytest
from vector2 import App, Db, Model, contract, key, provider, query, unit
from vector2.testing import Fake, FakeError, Real, TestApp, app_test, expect, unit_test


class Volume(Model):
    id: int = key()
    title: str


@unit
class Library:
    db: Db

    @query(path="/{id}", public=True)
    async def one(self, id: int) -> Volume:
        return await self.db.get(Volume, id)

    @query(public=True)
    async def timeout(self) -> float:
        return self.db.long_transaction


class Clock(Protocol):
    def now(self) -> int: ...


@provider
def wall_clock() -> Clock:
    raise RuntimeError("the real clock must not be used in a test")


@unit
class Stock:
    clock: Clock

    @contract
    async def left(self, product: str) -> int:
        return 5 + self.clock.now()

    async def audit(self, product: str) -> str:
        return product


@unit
class Shop:
    stock: Stock

    @query(public=True)
    async def left(self, product: str) -> int:
        return await self.stock.left(product)


def test_a_fake_db_needs_no_database_settings():
    @unit_test(Library)
    class TestLibrary:
        library: Library
        db: Fake[Db]

        async def gets_a_row(self):
            self.db.answer(Db.get, Volume(id=1, title="Dune"))
            assert (await self.library.one(1)).title == "Dune"

    TestLibrary().test_gets_a_row()


def test_a_fake_db_works_with_database_settings_too():
    @unit_test(Library, config={"database": {"name": "shelf", "user": "app", "host": "127.0.0.1", "port": 1}})
    class TestLibrary:
        library: Library
        db: Fake[Db]

        async def gets_a_row(self):
            self.db.answer(Db.get, Volume(id=1, title="Dune"))
            assert (await self.library.one(1)).title == "Dune"

    TestLibrary().test_gets_a_row()


def test_an_attribute_of_a_fake_is_set_by_the_test():
    @unit_test(Library)
    class TestLibrary:
        library: Library
        db: Fake[Db]

        async def sets_it(self):
            self.db.attribute("long_transaction", 2.5)
            assert await self.library.timeout() == 2.5

    TestLibrary().test_sets_it()


def test_reading_an_attribute_the_fake_does_not_have_fails_with_clear_text():
    @unit_test(Library)
    class TestLibrary:
        library: Library
        db: Fake[Db]

        async def reads_it(self):
            await self.library.timeout()

    with pytest.raises(FakeError, match=r"Db\.long_transaction is read"):
        TestLibrary().test_reads_it()


def test_a_generic_answer_is_checked_against_the_model_passed():
    @unit_test(Library)
    class TestLibrary:
        library: Library
        db: Fake[Db]

        async def wrong_model(self):
            self.db.answer(Db.get, "not a volume")
            await self.library.one(1)

    with pytest.raises(FakeError, match=r"answered Db\.get with str, but Db\.get returns Volume"):
        TestLibrary().test_wrong_model()


def test_an_undeclared_unit_is_a_strict_fake():
    @unit_test(Shop)
    class TestShop:
        shop: Shop

        async def left(self):
            await self.shop.left("pen")

    with pytest.raises(FakeError, match=r"has no answer for Stock\.left"):
        TestShop().test_left()


def test_a_declared_fake_unit_answers_its_contract():
    @unit_test(Shop)
    class TestShop:
        shop: Shop
        stock: Fake[Stock]

        async def left(self):
            self.stock.answer(Stock.left, 3)
            assert await self.shop.left("pen") == 3

    TestShop().test_left()


def test_a_method_without_contract_cannot_be_answered_on_a_fake_unit():
    @unit_test(Shop)
    class TestShop:
        shop: Shop
        stock: Fake[Stock]

        async def audit(self):
            self.stock.answer(Stock.audit, "x")

    with pytest.raises(FakeError, match=r"Stock\.audit is not a @contract method"):
        TestShop().test_audit()


def test_a_real_unit_runs_with_its_own_needs_faked():
    @unit_test(Shop)
    class TestShop:
        shop: Shop
        stock: Real[Stock]
        clock: Fake[Clock]

        async def left(self):
            self.clock.answer(Clock.now, 2)
            assert await self.shop.left("pen") == 7

    TestShop().test_left()


@app_test(App(Shop, Stock))
class TestShopInApp:
    api: TestApp
    stock: Fake[Stock]

    async def left_uses_the_fake_unit(self):
        self.stock.answer(Stock.left, 9)
        expect(await self.api.call("Shop.left", {"product": "pen"})).equals(9)
        assert len(self.stock.calls(Stock.left)) == 1

