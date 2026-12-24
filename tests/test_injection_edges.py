"""Injection cases that once gave two providers, a missing value or a wrong refusal."""

import sys
import types
from dataclasses import dataclass, field
from typing import Annotated

import pytest

from vector2 import App, Inject, Named, provider, query, unit
from vector2.testing import TestApp


class Pay:
    pass


@provider(flavor="dev")
class FakePay(Pay):
    pass


class Check:
    pass


@provider
class OneCheck(Check):
    pass


@unit
class Shop:
    pay: Pay

    @query(public=True)
    def n(self) -> str:
        return type(self.pay).__name__


@unit
class Health:
    checks: list[Check]

    @query(public=True)
    def n(self) -> int:
        return len(self.checks)


async def test_listed_and_marked_flavored_is_one():
    async with TestApp(App(Shop, provide=[FakePay])) as t:
        assert (await t.call("Shop.n")).json == "FakePay"


async def test_list_has_no_twin():
    async with TestApp(App(Health, provide=[OneCheck])) as t:
        assert (await t.call("Health.n")).json == 1


class Real:
    pass


@provider
def real() -> Real:
    return Real()


class FakeReal(Real):
    pass


@unit
class Uses:
    r: Real

    @query(public=True)
    def n(self) -> str:
        return type(self.r).__name__


async def test_replace_with_subclass():
    async with TestApp(App(Uses, replace=[FakeReal])) as t:
        assert (await t.call("Uses.n")).json == "FakeReal"


async def test_replace_with_ready_object():
    async with TestApp(App(Uses, replace=[FakeReal()])) as t:
        assert (await t.call("Uses.n")).json == "FakeReal"


class Two:
    who = ""


@provider(flavor="dev")
def two_dev() -> Two:
    return Two()


@provider(flavor="release")
def two_rel() -> Two:
    return Two()


@unit
class UsesTwo:
    t: Two

    @query(public=True)
    def n(self) -> str:
        return self.t.who


def two_test() -> Two:
    x = Two()
    x.who = "test"
    return x


async def test_replace_with_two_flavors():
    async with TestApp(App(UsesTwo, replace=[two_test])) as t:
        assert (await t.call("UsesTwo.n")).json == "test"


@provider
@dataclass
class Late:
    r: Real = field(init=False)


@unit
class UsesLate:
    late: Late

    @query(public=True)
    def n(self) -> str:
        return type(self.late.r).__name__


async def test_dataclass_init_false():
    async with TestApp(App(UsesLate)) as t:
        assert (await t.call("UsesLate.n")).json == "Real"


@provider(name="blue")
def blue() -> Real:
    x = Real()
    x.c = "blue"
    return x


class Step:
    pass


@provider
class OneStep(Step):
    pass


@provider(scope="request")
class ReqCheck(Step):
    pass


@unit
class Handler:
    @query(public=True)
    def named(self, r: Inject[Annotated[Real, Named("blue")]]) -> str:
        return r.c

    @query(public=True)
    def many(self, c: Inject[list[Step]]) -> list[str]:
        return [type(x).__name__ for x in c]


async def test_handler_named_and_list():
    async with TestApp(App(Handler)) as t:
        assert (await t.call("Handler.named")).json == "blue"
        assert (await t.call("Handler.many")).json == ["OneStep", "ReqCheck"]
        assert (await t.call("Handler.many")).json == ["OneStep", "ReqCheck"]


class Bank:
    pass


@provider
class BankA(Bank):
    pass


@provider(gives=Bank)
class BankFake(Bank):
    pass


@unit
class UsesBank:
    b: Bank

    @query(public=True)
    def n(self) -> str:
        return type(self.b).__name__


async def test_replace_sibling_by_gives():
    async with TestApp(App(UsesBank, replace=[BankFake])) as t:
        assert (await t.call("UsesBank.n")).json == "BankFake"


@dataclass
class EqFake(Real):
    v: int = 1


async def test_replace_unhashable_object():
    async with TestApp(App(Uses, replace=[EqFake()])) as t:
        assert (await t.call("Uses.n")).json == "EqFake"


def _module(monkeypatch, name, code):
    module = types.ModuleType(name)
    monkeypatch.setitem(sys.modules, name, module)
    exec(code, module.__dict__)  # noqa: S102 - fixed test source
    return module


async def test_same_unit_name_in_two_modules_and_unseen_hint(monkeypatch):
    _module(monkeypatch, "zz_iface", "class Thing: pass")
    a = _module(
        monkeypatch,
        "zz_a",
        """
from vector2 import provider, unit, query, Inject
from zz_iface import Thing
@provider
class A(Thing): pass
@unit(path="/a")
class Same:
    @query(public=True)
    def n(self, t: Inject[Thing]) -> str: return type(t).__name__
""",
    )
    b = _module(
        monkeypatch,
        "zz_b",
        """
from vector2 import provider, unit, query, Inject
from zz_iface import Thing
@unit(path="/b")
class Lonely:
    t: Thing
""",
    )
    async with TestApp(App(a.Same)) as t:
        assert (await t.call("Same.n")).json == "A"
    with pytest.raises(Exception, match=r"A at zz_a.*import it in zz_b"):
        App(b.Lonely)


async def test_a_ready_unit_of_the_framework_uses_the_apps_provider(monkeypatch):
    ready = _module(
        monkeypatch,
        "vector2.zz_ready",
        """
from vector2 import unit, query, Inject
class Clock:
    name = "none"
@unit(path="/ready")
class Ready:
    @query(public=True)
    def n(self, c: Inject[Clock]) -> str: return c.name
""",
    )
    app_module = _module(
        monkeypatch,
        "zz_app",
        """
from vector2 import provider, unit, query
from vector2.zz_ready import Clock
@provider
def clock() -> Clock:
    made = Clock(); made.name = "app"; return made
@unit
class Mine:
    @query(public=True)
    def n(self) -> str: return "mine"
""",
    )
    async with TestApp(App(app_module.Mine, ready.Ready)) as t:
        assert (await t.call("Ready.n")).json == "app"
