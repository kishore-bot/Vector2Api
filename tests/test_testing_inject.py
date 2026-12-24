"""Declarative test classes (`@app_test`, `@unit_test`, `Fake[T]`, `@cases`).

Each rule has a test for its error text too. A test that must fail is called from outside, inside
pytest.raises, so a broken test class never reaches the rest of this file."""

import asyncio
import subprocess
import sys
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Annotated, Protocol

import pytest
from vector2 import App, Inject, Named, provider, query, unit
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

OPENED: list[str] = []
CLOSED: list[str] = []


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

    @query(public=True)
    def sent(self) -> int:
        return self.mail.sent_count()


class Store:
    name = "store"


@provider
async def store() -> AsyncIterator[Store]:
    OPENED.append("store")
    try:
        yield Store()
    finally:  # runs when the test fails or is cancelled too: the exception is thrown in at yield
        CLOSED.append("store")


@unit
class Shop:
    store: Store

    @query(public=True)
    def touch(self) -> str:
        return self.store.name


@app_test(App(Orders, config={}))
class TestOrdersOverHttp:
    api: TestApp
    mail: Fake[Mail]

    async def sends_a_receipt(self):
        self.mail.answer(Mail.send, "sent to pen")
        reply = await self.api.call("Orders.receipt", {"product": "pen"})
        expect(reply).success().equals("sent to pen")
        assert [call.args for call in self.mail.calls(Mail.send)] == [("pen",)]

    async def a_test_starts_with_no_calls(self):
        # Isolation: the calls of the test above must not be seen here.
        assert self.mail.calls(Mail.send) == []
        self.mail.answer(Mail.send, "second")
        expect(await self.api.call("Orders.receipt", {"product": "cup"})).equals("second")

    @cases(pen=("pen", "sent pen"), cup=("cup", "sent cup"))
    async def answers_each_product(self, product: str, text: str):
        self.mail.answer(Mail.send, text)
        expect(await self.api.call("Orders.receipt", {"product": product})).equals(text)


@app_test(App(Orders, config={}))
class TestTypedCount:
    api: TestApp
    mail: Fake[Mail]

    async def counts_come_from_the_fake(self):
        self.mail.answer(Mail.sent_count, 3)
        expect(await self.api.call("Orders.sent")).equals(3)


# Fakes for every kind of provider: named, list, interface, flavor and request scope.


class Pool:
    def __init__(self, name: str = "main") -> None:
        self.name = name

    def label(self) -> str:
        return self.name


@provider
def main_pool() -> Pool:
    return Pool("main")


@provider(name="reports")
def reports_pool() -> Pool:
    return Pool("reports")


class Check:
    def label(self) -> str:
        return ""


@provider
class DatabaseCheck(Check):
    def label(self) -> str:
        return "database"


@provider
class CacheCheck(Check):
    def label(self) -> str:
        return "cache"


class Payments:
    def charge(self, cents: int) -> str:
        return "real"


@provider(flavor="dev")
class DevPayments(Payments):
    def charge(self, cents: int) -> str:
        return f"dev {cents}"


@provider(flavor="release")
class BankPayments(Payments):
    def charge(self, cents: int) -> str:
        raise RuntimeError("the bank must not be used in dev")


@provider(scope="request")
class Ticket:
    def code(self) -> str:
        return "real ticket"


@unit
class Wide:
    reports: Annotated[Pool, Named("reports")]
    main: Pool
    checks: list[Check]
    payments: Payments

    @query(public=True)
    def pools(self) -> list[str]:
        return [self.reports.label(), self.main.label()]

    @query(public=True)
    def check_labels(self) -> list[str]:
        return sorted(check.label() for check in self.checks)

    @query(public=True)
    def pay(self) -> str:
        return self.payments.charge(500)

    @query(public=True)
    def ticket(self, ticket: Inject[Ticket]) -> str:
        return ticket.code()


@app_test(App(Wide, config={}))
class TestEveryProviderKind:
    api: TestApp
    reports: Fake[Annotated[Pool, Named("reports")]]
    check: Fake[DatabaseCheck]  # pyright: ignore[reportGeneralTypeIssues]
    payments: Fake[Payments]
    ticket: Fake[Ticket]

    async def named_list_flavor_and_request_fakes_work(self):
        self.reports.answer(Pool.label, "fake reports")
        self.check.answer(Check.label, "fake database")
        self.payments.answer(Payments.charge, "fake money")
        self.ticket.answer(Ticket.code, "fake ticket")
        expect(await self.api.call("Wide.pools")).equals(["fake reports", "main"])
        expect(await self.api.call("Wide.check_labels")).equals(["cache", "fake database"])
        expect(await self.api.call("Wide.pay")).equals("fake money")
        expect(await self.api.call("Wide.ticket")).equals("fake ticket")
        assert [call.args for call in self.payments.calls(Payments.charge)] == [(500,)]
        assert [call.args for call in self.ticket.calls(Ticket.code)] == [()]
        assert len(self.reports.calls(Pool.label)) == 1
        assert len(self.check.calls(Check.label)) == 1


# Errors at class definition: SetupError, raised before any test runs.


def test_a_class_name_without_test_is_refused():
    with pytest.raises(SetupError, match=r"must start with Test.*Rename it to TestBad"):
        @app_test(App(Orders, config={}))
        class Bad:
            mail: Fake[Mail]


def test_a_class_with_init_is_refused():
    with pytest.raises(SetupError, match="must not have __init__"):
        @app_test(App(Orders, config={}))
        class TestBad:
            mail: Fake[Mail]

            def __init__(self) -> None:
                pass


def test_a_field_that_is_not_a_test_field_says_what_to_write():
    with pytest.raises(SetupError, match=r"TestBad\.clock: Store is not a test field\. Write clock: Fake\[Store\]"):
        @app_test(App(Shop, config={}))
        class TestBad:
            clock: Store


def test_a_fake_for_a_type_nobody_gives_is_refused():
    class Lonely:
        pass

    with pytest.raises(SetupError, match=r"TestBad\.payments: nothing in the app gives Lonely\. Remove the field"):
        @app_test(App(Orders, config={}))
        class TestBad:
            payments: Fake[Lonely]


def test_a_fake_for_a_type_nobody_asks_for_is_refused():
    with pytest.raises(SetupError, match=r"nothing in the app asks for Mail\. Remove the field mail"):
        @app_test(App(Shop, provide=[smtp], config={}))
        class TestBad:
            mail: Fake[Mail]


def test_two_unnamed_providers_of_one_type_need_a_name_in_the_field():
    with pytest.raises(SetupError, match=r"2 providers give Check: DatabaseCheck, CacheCheck"):
        @app_test(App(Wide, config={}))
        class TestBad:
            check: Fake[Check]


def test_a_unit_test_cannot_declare_the_api():
    with pytest.raises(SetupError, match=r"TestApp needs @app_test"):
        @unit_test(Orders)
        class TestBad:
            api: TestApp


def test_cases_cannot_give_more_values_than_parameters():
    with pytest.raises(SetupError, match=r"case 'empty' gives 3 values, but the method has 2 parameters after self"):
        @cases(empty=("", 400, 1))
        async def checks(self, product: str, status: int): ...


# Errors while a test runs: FakeError, with the text that says what to write.


def test_answering_a_method_the_class_does_not_have_is_refused():
    fake: Fake[Mail] = Fake()
    fake._bind(Mail, None, "app")
    with pytest.raises(FakeError, match=r"Fake\[Mail\] has no method _nope\. Its methods are: send, sent_count"):
        fake.answer(_nope, "x")  # type: ignore[arg-type]


def _nope() -> None: ...


def test_an_answer_of_the_wrong_type_is_refused():
    fake: Fake[Mail] = Fake()
    fake._bind(Mail, None, "app")
    with pytest.raises(FakeError, match=r"Fake\[Mail\]\.answer\(Mail\.sent_count, \.\.\.\): sent_count returns int, not str"):
        fake.answer(Mail.sent_count, "three")


def test_an_answer_for_a_method_that_returns_none_is_refused():
    class Sink(Protocol):
        def drop(self, text: str) -> None: ...

    fake: Fake[Sink] = Fake()
    fake._bind(Sink, None, "app")
    with pytest.raises(FakeError, match="drop returns None"):
        fake.answer(Sink.drop, "x")  # type: ignore[arg-type]


def test_a_method_with_no_answer_fails_the_test_with_a_clear_error():
    @app_test(App(Orders, config={}))
    class TestForgetsAnAnswer:
        api: TestApp
        mail: Fake[Mail]

        async def calls_without_an_answer(self):
            await self.api.call("Orders.receipt", {"product": "pen"})

    with pytest.raises(FakeError, match=r"Fake\[Mail\] has no answer for Mail\.send, which must return str\. "
                                        r"In the test, call fake\.answer\(Mail\.send, value\)"):
        getattr(TestForgetsAnAnswer(), "test_calls_without_an_answer")()  # noqa: B009 - installed by the class decorator


def test_a_typed_answer_is_returned_to_the_app():
    getattr(TestTypedCount(), "test_counts_come_from_the_fake")()  # noqa: B009 - installed by the class decorator


# Isolation and cleanup


@unit_test(Orders)
class TestOrdersUnit:
    orders: Orders
    mail: Fake[Mail]

    async def calls_the_unit_directly(self):
        self.mail.answer(Mail.send, "direct")
        assert await self.orders.receipt("pen") == "direct"
        assert len(self.mail.calls(Mail.send)) == 1

    async def every_test_starts_clean(self):
        assert self.mail.calls(Mail.send) == []


@app_test(App(Shop, config={}))
class TestAfterCancelled:
    api: TestApp

    async def runs_after_a_cancelled_test(self):
        expect(await self.api.call("Shop.touch")).equals("store")


def test_a_cancelled_test_still_closes_the_app():
    @app_test(App(Shop, config={}))
    class TestCancelled:
        api: TestApp

        async def cancelled_in_the_middle(self):
            expect(await self.api.call("Shop.touch")).equals("store")
            raise asyncio.CancelledError()

    opened, closed = len(OPENED), len(CLOSED)
    with pytest.raises(asyncio.CancelledError):
        getattr(TestCancelled(), "test_cancelled_in_the_middle")()  # noqa: B009 - installed by the class decorator
    assert OPENED[opened:] == ["store"] and CLOSED[closed:] == ["store"]


def test_the_next_test_gets_a_new_app_and_closes_it():
    opened, closed = len(OPENED), len(CLOSED)
    getattr(TestAfterCancelled(), "test_runs_after_a_cancelled_test")()  # noqa: B009 - installed by the class decorator
    assert OPENED[opened:] == ["store"] and CLOSED[closed:] == ["store"]


def test_import_of_an_app_does_not_load_the_test_layer():
    code = ("import sys; import vector2; from vector2 import App, unit; "
            "assert 'pytest' not in sys.modules and 'vector2.testing' not in sys.modules, 'loaded'")
    result = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True,
                            cwd=Path(__file__).parent, check=False)
    assert result.returncode == 0, result.stderr
