"""Features: what belongs to which one, who may ask whom, and what the app
refuses at the start."""

import asyncio
import sys
import types

import pytest

from vector2 import App, Feature, StartupError, query, repo, service, unit
from conftest import TCP


@repo
class Rows:
    def all(self) -> str:
        return "rows"


@service
class Rules:
    rows: Rows

    def all(self) -> str:
        return self.rows.all()


@unit
class Items:
    rules: Rules
    rows: Rows

    @query(public=True)
    def listed(self) -> str:
        return self.rules.all() + " " + self.rows.all()


@unit
class Health:
    @query(public=True)
    def ready(self) -> str:
        return "yes"


def package(monkeypatch, name: str, source: str) -> types.ModuleType:
    """A module of this name, as if it were a file of the app."""
    module = types.ModuleType(name)
    monkeypatch.setitem(sys.modules, name, module)
    exec(compile(source, f"{name}.py", "exec"), module.__dict__)
    return module


ORDERS = """
from vector2 import Feature, query, unit

@unit
class Orders:
    @query(public=True)
    def count(self) -> int:
        return 1

made = Feature(Orders)
"""


async def test_features_and_plain_units_serve_together(serving):
    app = App(Feature(Items, name="items"), Health, config=TCP)
    async with serving(app) as (client, _):
        assert (await client.call("GET", "/items/listed")).text == '"rows rows"'
        assert (await client.call("GET", "/health/ready")).text == '"yes"'


@pytest.mark.parametrize("module", ["features.orders", "features.orders.feature", "orders"])
def test_the_name_is_the_package_that_makes_the_feature(monkeypatch, module):
    assert package(monkeypatch, module, ORDERS).made.name == "orders"


def test_two_features_with_one_name_are_refused(monkeypatch):
    first = package(monkeypatch, "one.orders", ORDERS)
    second = package(monkeypatch, "two.orders", ORDERS)
    with pytest.raises(StartupError, match="two features are named orders"):
        App(first.made, second.made, config=TCP)


def test_an_empty_feature_is_refused():
    with pytest.raises(StartupError, match="is empty"):
        Feature(name="nothing")


def test_a_repo_is_not_a_member():
    with pytest.raises(StartupError, match="not a @unit or a @service"):
        Feature(Rows, name="rows")


def test_a_unit_listed_in_two_features_is_refused():
    with pytest.raises(StartupError, match="listed more than once"):
        App(Feature(Health, name="one"), Feature(Health, name="two"), config=TCP)


async def test_a_service_of_a_feature_is_made_without_being_asked(serving):
    made = []

    @service
    class Worker:
        def __init__(self):
            made.append(self)

    app = App(Feature(Worker, name="jobs"), Health, config=TCP)
    async with serving(app):
        assert len(made) == 1


@service
class Mail:
    pass


@repo
class Audit:
    mail: Mail


@unit
class Logs:
    audit: Audit


def test_a_repo_cannot_ask_a_service():
    with pytest.raises(StartupError, match="is a @repo, but it asks for the service Mail"):
        App(Logs, config=TCP)


@unit
class Page:
    health: Health


def test_nothing_asks_for_a_unit():
    with pytest.raises(StartupError, match="Health is a unit"):
        App(Page, Health, config=TCP)


def test_a_needed_module_must_be_in_use():
    feature = Feature(Health, needs=("postgres",), name="health")
    with pytest.raises(StartupError, match="vector2 install postgres"):
        App(feature, config=TCP)


def test_needs_takes_a_tuple():
    with pytest.raises(StartupError, match="needs takes a tuple"):
        Feature(Health, needs="postgres", name="health")


def test_the_shape_follows_the_features_unless_the_file_says():
    assert App(Health, config=TCP).shape == "monolith"
    assert App(Feature(Health, name="health"), config=TCP).shape == "modular"
    assert App(Health, config=TCP + '[shape]\nkind = "services"\n').shape == "services"


def test_an_unknown_shape_names_the_three():
    with pytest.raises(StartupError, match="monolith, modular, services"):
        App(Health, config=TCP + '[shape]\nkind = "micro"\n')


class Hold:
    """An event for each test: one that waited belongs to the loop of its test."""

    def clear(self) -> None:
        self.event = asyncio.Event()

    def set(self) -> None:
        self.event.set()

    async def wait(self) -> None:
        await self.event.wait()


hold = Hold()


@unit
class Slow:
    @query(public=True)
    async def wait(self) -> str:
        await hold.wait()
        return "done"


async def test_a_full_feature_refuses_every_unit_of_it(serving):
    hold.clear()
    app = App(Feature(Slow, Health, max_inflight=1, name="busy"), config=TCP)
    async with serving(app) as (client, _):
        first = asyncio.ensure_future(client.call("GET", "/slow/wait"))
        await asyncio.sleep(0.2)
        assert (await client.call("GET", "/health/ready")).status == 503
        hold.set()
        assert (await first).status == 200
        assert (await client.call("GET", "/health/ready")).status == 200


async def test_a_ready_object_of_a_marked_class_can_be_given(serving):
    class FakeRows(Rows):
        def all(self) -> str:
            return "fake"

    for given in ({"provide": [FakeRows()]}, {"replace": [FakeRows()]}, {"replace": [FakeRows]}):
        app = App(Items, config=TCP, **given)
        async with serving(app) as (client, _):
            assert (await client.call("GET", "/items/listed")).text == '"fake fake"'
    async with serving(App(Items, provide=[Rows()], config=TCP)) as (client, _):
        assert (await client.call("GET", "/items/listed")).text == '"rows rows"'


def test_what_modules_prepare_includes_services_and_repos():
    loaded = App(Items, config=TCP)._units()
    assert {Items, Rules, Rows} <= set(loaded)


async def test_a_plain_unit_next_to_a_feature_has_no_gate(serving):
    hold.clear()
    app = App(Feature(Slow, max_inflight=1, name="busy"), Health, config=TCP)
    async with serving(app) as (client, _):
        first = asyncio.ensure_future(client.call("GET", "/slow/wait"))
        await asyncio.sleep(0.2)
        assert (await client.call("GET", "/health/ready")).status == 200
        hold.set()
        await first


@unit(max_inflight=1)
class Narrow:
    @query(public=True)
    async def wait(self) -> str:
        await hold.wait()
        return "done"


async def test_a_refusal_by_the_unit_gives_the_place_of_the_feature_back(serving):
    hold.clear()
    app = App(Feature(Narrow, Health, max_inflight=2, name="busy"), config=TCP)
    async with serving(app) as (client, _):
        first = asyncio.ensure_future(client.call("GET", "/narrow/wait"))
        await asyncio.sleep(0.2)
        for _ in range(5):
            assert (await client.call("GET", "/narrow/wait")).status == 503
        assert (await client.call("GET", "/health/ready")).status == 200
        hold.set()
        assert (await first).status == 200


THING = """
from vector2 import Feature, unit

@unit
class Thing:
    pass
"""


def test_the_longest_package_owns_and_only_at_a_dot(monkeypatch):
    package(monkeypatch, "shop.orders_old", THING)
    package(monkeypatch, "shop.orders.sub", THING)
    outer = package(monkeypatch, "shop", THING + "made = Feature(Thing)")
    orders = package(monkeypatch, "shop.orders", THING + "made = Feature(Thing)")
    old, sub = sys.modules["shop.orders_old"].Thing, sys.modules["shop.orders.sub"].Thing
    # A unit in the package of another feature cannot be listed here.
    with pytest.raises(StartupError, match="package of the feature orders"):
        App(Feature(sub, name="other"), orders.made, config=TCP)
    # `shop.orders_old` is not inside `shop.orders`: it is inside `shop`.
    with pytest.raises(StartupError, match="package of the feature shop"):
        App(Feature(old, name="other"), orders.made, outer.made, config=TCP)
