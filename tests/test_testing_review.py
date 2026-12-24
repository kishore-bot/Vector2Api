"""Review fixes for the test classes (P81 review). Each test was written before its fix and was red first.

Classes that must fail are defined inside the test, so one red test never breaks the module."""

import asyncio
import inspect
import socket
import subprocess
import sys
import threading
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Protocol

import pytest
from vector2 import App, provider, query, unit
from vector2.testing import (
    Fake,
    FakeError,
    SetupError,
    TestApp,
    app_test,
    cases,
    expect,
    unit_test,
)
from di_review_shared import Orders as SharedOrders
from di_review_shared import SharedMailTests


class Mail(Protocol):
    async def send(self, to: str) -> str: ...

    def sent_count(self) -> int: ...


@provider
async def smtp() -> AsyncIterator[Mail]:
    raise RuntimeError("the real mail server must not open in a test")
    yield  # pragma: no cover


@unit
class Orders:
    mail: Mail

    @query(public=True)
    async def receipt(self, product: str) -> str:
        return await self.mail.send(product)

    async def safe(self, product: str) -> str:
        try:
            return await self.mail.send(product)
        except Exception:  # noqa: BLE001 - the unit catches the fake's error on purpose (item 9)
            return "failed quietly"


def make_hand_mail() -> type:
    """A hand-written fake: a provider that gives the interface. Made per test, so that it is not found by
    module scan next to the real provider of Mail."""

    @provider(gives=Mail)
    class HandMail:
        async def send(self, to: str) -> str:
            return "hand " + to

        def sent_count(self) -> int:
            return 0

    return HandMail


# 1. replace= given to App is kept, and a field wins over it for the same provider.


def test_app_level_replace_is_kept_for_app_tests():
    HandMail = make_hand_mail()

    @app_test(App(Orders, replace=[HandMail], config={}))
    class TestKept:
        api: TestApp

        async def uses_the_app_level_fake(self):
            expect(await self.api.call("Orders.receipt", {"product": "pen"})).equals("hand pen")

    TestKept().test_uses_the_app_level_fake()


def test_a_field_wins_over_an_app_level_replace_of_the_same_provider():
    HandMail = make_hand_mail()

    @app_test(App(Orders, replace=[HandMail], config={}))
    class TestFieldWins:
        api: TestApp
        mail: Fake[Mail]

        async def uses_the_field(self):
            self.mail.answer(Mail.send, "from the field")
            expect(await self.api.call("Orders.receipt", {"product": "pen"})).equals("from the field")

    TestFieldWins().test_uses_the_field()


# 2. A unit test: undeclared providers are strict automatic fakes; Real[...] is the only way to get a real one.


def test_an_undeclared_provider_in_a_unit_test_is_a_strict_fake():
    @unit_test(Orders)
    class TestNoNetwork:
        orders: Orders

        async def needs_an_answer(self):
            await self.orders.receipt("pen")

    with pytest.raises(FakeError, match=r"has no answer for Mail\.send"):
        TestNoNetwork().test_needs_an_answer()


class Prices:
    def price(self) -> int:
        return 5


@provider
def prices() -> Prices:
    return Prices()


@unit
class Priced:
    prices: Prices

    @query(public=True)
    def cost(self) -> int:
        return self.prices.price()


def test_real_provider_is_given_only_when_asked_for_with_real():
    from vector2.testing import Real

    @unit_test(Priced)
    class TestReal:
        priced: Priced
        prices: Real[Prices]

        async def uses_the_real_price(self):
            assert self.prices.price() == 5

    TestReal().test_uses_the_real_price()


# 3. Db: an app test skips without the test database; a unit test with Db and no fake is an error.


def _listener() -> tuple[socket.socket, list[object]]:
    server = socket.create_server(("127.0.0.1", 0))
    accepted: list[object] = []

    def accept() -> None:
        server.settimeout(0.5)
        try:
            while True:
                connection, _ = server.accept()
                accepted.append(connection)
                connection.close()
        except OSError:
            return

    threading.Thread(target=accept, daemon=True).start()
    return server, accepted


def test_a_unit_test_with_db_and_no_fake_is_an_error_and_never_connects():
    from vector2.data.db import Db

    @unit
    class Ledger:
        db: Db

        @query(public=True)
        def count(self) -> int:
            return 0

    server, accepted = _listener()
    try:
        port = server.getsockname()[1]
        with pytest.raises(SetupError, match=r"Ledger\.db needs Db\. Write db: Fake\[Db\]"):
            @unit_test(Ledger, config={"database": {"name": "vector", "user": "app", "host": "127.0.0.1", "port": port}})
            class TestLedger:
                ledger: Ledger

                async def counts(self):
                    assert self.ledger.count() == 0
    finally:
        server.close()
    assert accepted == []


def test_an_app_test_with_db_skips_without_the_test_database_and_never_connects():
    from vector2.data.db import Db

    @unit
    class Books:
        db: Db

        @query(public=True)
        def count(self) -> int:
            return 0

    server, accepted = _listener()
    try:
        port = server.getsockname()[1]

        @app_test(App(Books, config={"database": {"name": "vector", "user": "app", "host": "127.0.0.1", "port": port}}))
        class TestBooks:
            api: TestApp

            async def counts(self):
                expect(await self.api.call("Books.count")).equals(0)

        with pytest.raises(pytest.skip.Exception, match="requires vector test --database"):
            TestBooks().test_counts()
    finally:
        server.close()
    assert accepted == []


# 4. TestApp works where pytest is not installed.


def test_testing_imports_without_pytest():
    code = ("import sys; sys.modules['pytest'] = None; "
            "from vector2.testing import TestApp, app_test, expect, Fake, unit_test; print('ok')")
    result = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, cwd=Path(__file__).parent,
                            check=False)
    assert result.returncode == 0 and "ok" in result.stdout, result.stderr


# 5. A fake method takes the arguments of the real method, and no others.


def test_a_fake_call_with_wrong_arguments_fails_the_test():
    fake: Fake[Mail] = Fake()
    fake._bind(Mail, None, "app")
    instance = fake._provider()
    with pytest.raises(FakeError, match=r"Mail\.send got arguments the real method does not take"):
        asyncio.run(instance.send("pen", "extra"))  # type: ignore[call-arg]


# 6. Return types are checked when they are not plain classes; a missing or unreadable one is an error.


def test_an_answer_is_checked_against_optional_and_list_return_types():
    class Shelf(Protocol):
        def find(self, key: str) -> str | None: ...

        def items(self) -> list[str]: ...

    fake: Fake[Shelf] = Fake()
    fake._bind(Shelf, None, "app")
    fake.answer(Shelf.find, None)
    with pytest.raises(FakeError, match=r"find returns str \| None, not int"):
        fake.answer(Shelf.find, 3)  # type: ignore[arg-type]
    with pytest.raises(FakeError, match=r"items returns list\[str\], not list"):
        fake.answer(Shelf.items, [1, 2])  # type: ignore[arg-type]


def test_a_method_without_a_return_type_is_refused_when_the_class_is_read():
    class NoReturn(Protocol):
        def run(self, text: str): ...

    with pytest.raises(SetupError, match=r"run has no return type"):
        @app_test(App(Orders, config={}))
        class TestBad:
            fake: Fake[NoReturn]


# 7. Properties and public attributes do not stop a fake at import. Reading one that the test did not set fails.


class Gauge(Protocol):
    @property
    def level(self) -> int: ...


@provider
def real_gauge() -> Gauge:
    raise RuntimeError("the real gauge must not be used in a test")


class Tank:
    size: int = 3

    def fill(self) -> int:
        return 1


@provider
def real_tank() -> Tank:
    raise RuntimeError("the real tank must not be used in a test")


@unit
class GaugeUser:
    gauge: Gauge

    @query(public=True)
    async def level(self) -> int:
        return self.gauge.level


@unit
class TankUser:
    tank: Tank

    @query(public=True)
    async def size(self) -> int:
        return self.tank.size


def test_a_property_that_is_read_fails_with_clear_text():
    @unit_test(GaugeUser)
    class TestGauge:
        user: GaugeUser
        gauge: Fake[Gauge]

        async def reads_it(self):
            await self.user.level()

    with pytest.raises(FakeError, match=r"Gauge\.level is read"):
        TestGauge().test_reads_it()


def test_a_public_attribute_that_is_read_fails_with_clear_text():
    @unit_test(TankUser)
    class TestTank:
        user: TankUser
        tank: Fake[Tank]

        async def reads_it(self):
            await self.user.size()

    with pytest.raises(FakeError, match=r"Tank\.size is read"):
        TestTank().test_reads_it()


# 8. A plain def test is refused; a class with no tests is refused.


def test_a_plain_def_test_method_is_refused_at_import():
    with pytest.raises(SetupError, match=r"test_plain must be async def"):
        @app_test(App(Orders, config={}))
        class TestBad:
            api: TestApp

            def test_plain(self):
                pass


def test_a_class_with_no_tests_is_refused_at_import():
    with pytest.raises(SetupError, match=r"has no tests"):
        @app_test(App(Orders, config={}))
        class TestBad:
            api: TestApp


# 9. A fake error is not hidden by a unit that caught it.


def test_a_unit_that_catches_the_fake_error_still_fails_with_the_fake_message():
    @unit_test(Orders)
    class TestCaught:
        orders: Orders
        mail: Fake[Mail]

        async def safe_answer(self):
            assert await self.orders.safe("pen") == "sent"

    with pytest.raises(FakeError, match=r"has no answer for Mail\.send"):
        TestCaught().test_safe_answer()


# 10. A hand-written fake class is a field, and the field is the instance the app uses.


def test_a_hand_written_fake_is_a_field():
    HandMail = make_hand_mail()

    @app_test(App(Orders, config={}))
    class TestHand:
        api: TestApp
        mail: HandMail  # pyright: ignore[reportInvalidTypeForm]  # a class made per test, as a field

        async def uses_the_instance(self):
            assert isinstance(self.mail, HandMail)
            expect(await self.api.call("Orders.receipt", {"product": "pen"})).equals("hand pen")

    TestHand().test_uses_the_instance()


# 11. Fields and tests in a shared base class work in a decorated subclass.


class SharedMail:
    api: TestApp
    mail: Fake[Mail]

    async def test_shared_answer(self):
        self.mail.answer(Mail.send, "shared")
        expect(await self.api.call("Orders.receipt", {"product": "pen"})).equals("shared")




@app_test(App(SharedOrders, config={}))
class TestUsesSharedFields(SharedMailTests):
    """A decorated class that inherits fields and a test from a shared module."""


def test_a_shared_base_from_another_module_gives_its_tests_to_the_subclass():
    assert hasattr(TestUsesSharedFields, "test_receipt_comes_from_the_shared_fake")
    assert not inspect.iscoroutinefunction(TestUsesSharedFields.test_receipt_comes_from_the_shared_fake)
    TestUsesSharedFields().test_receipt_comes_from_the_shared_fake()


def test_tests_in_a_base_class_run_with_the_subclass_app():
    @app_test(App(Orders, config={}))
    class TestLeaf(SharedMail):
        api: TestApp

    assert not inspect.iscoroutinefunction(TestLeaf.test_shared_answer)  # a real test, not a coroutine
    TestLeaf().test_shared_answer()


# 12. @cases fills the first parameters; a pytest fixture fills the rest.


def test_cases_with_a_fixture_fills_only_the_first_parameters(tmp_path):
    @app_test(App(Orders, config={}))
    class TestFixture:
        api: TestApp
        mail: Fake[Mail]

        @cases(empty=("", 400), good=("pen", 200))
        async def checks(self, product: str, status: int, tmp_path):
            assert status in (200, 400)

    marks = [mark for mark in TestFixture.test_checks.pytestmark if mark.name == "parametrize"]
    assert marks[0].args[0] == "product,status"
