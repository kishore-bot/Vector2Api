"""Injection like Android Hilt: a provider is found by its type, builds what it
needs, and every mistake stops the app before it serves. Each rule has a test
for its errors too. Shared providers sit in di_shared.py and di_shared_two.py."""

import dataclasses
from collections.abc import AsyncIterator
from typing import Annotated, Protocol

import pytest
from di_shared import LOG, Policy, Pool, Session
from di_shared_two import Mixed
from vector2 import App, Inject, Named, StartupError, provider, query, unit

# Rule 1: found by type, and only what is asked is made


@provider
class Clock:
    def now(self) -> str:
        return "now"


@unit
class Stamp:
    clock: Clock


@unit
class Stamp2:
    clock: Clock


class Plain:
    """Not marked, so it must be listed."""


@unit
class NeedsPlain:
    plain: Plain


def test_a_marked_class_is_found_without_being_listed():
    app = App(Stamp, config={})
    assert app._graph.values[app._graph.units[Stamp]].clock.now() == "now"


@unit
class Refunds:
    policy: Policy


def test_a_marked_class_of_another_module_is_found_once():
    """It is seen twice: in the module that imports it and in the one that defines it."""
    app = App(Refunds, config={})
    assert app._graph.values[app._graph.units[Refunds]].policy.allows(500)


def test_an_unmarked_class_is_refused_with_both_ways_to_fix_it():
    with pytest.raises(StartupError, match=r"nothing provides it\. Mark a class or function with @provider, or pass provide="):
        App(NeedsPlain, config={})


def test_a_listed_value_wins_over_the_marked_class():
    listed = Clock()
    app = App(Stamp, provide=[listed], config={})
    assert app._graph.values[app._graph.units[Stamp]].clock is listed


async def test_the_same_provider_found_two_ways_is_one_instance():
    app = App(Stamp, Stamp2, config={})
    async with app._graph.running():
        first, second = (app._graph.values[app._graph.units[cls]] for cls in (Stamp, Stamp2))
        assert first.clock is second.clock


# Rule 2: constructor parameters are needs, like typed fields


@provider
class Report:
    def __init__(self, clock: Clock, title: str = "x") -> None:
        self.clock = clock
        self.title = title


@provider
@dataclasses.dataclass
class Receipt:
    clock: Clock
    total: int = 0


@provider
class Labelled:
    pool: Pool  # a field: set after the constructor

    def __init__(self, clock: Clock) -> None:
        self.clock = clock


@unit
class Printer:
    report: Report
    receipt: Receipt
    labelled: Labelled


async def test_constructor_parameters_and_fields_are_filled_at_start():
    app = App(Printer, config={})
    async with app._graph.running():
        printer = app._graph.values[app._graph.units[Printer]]
        assert printer.report.clock.now() == "now"
        assert printer.report.title == "x"  # the default is kept
        assert printer.receipt.clock.now() == "now"
        assert printer.receipt.total == 0
        assert printer.labelled.clock.now() == "now"
        assert printer.labelled.pool.name == "main"


# Rule 3: names, like @Named


@unit
class Reports:
    reports: Annotated[Pool, Named("reports")]
    main: Pool


async def test_a_named_field_gets_the_named_provider():
    app = App(Reports, config={})
    async with app._graph.running():
        unit_ = app._graph.values[app._graph.units[Reports]]
        assert unit_.reports.name == "reports"
        assert unit_.main.name == "main"


@unit
class UnknownName:
    pool: Annotated[Pool, Named("missing")]


def test_an_unknown_name_lists_the_known_names():
    with pytest.raises(StartupError, match="nothing provides it with that name. Names of Pool: reports"):
        App(UnknownName, config={})


def test_two_unnamed_providers_of_one_type_are_an_error_that_suggests_names():
    with pytest.raises(StartupError, match=r"there is more than one.*Give them names with @provider\(name="):
        App(Mixed, config={})


# Rule 4: interfaces, like @Binds


class Outbox(Protocol):
    def send(self) -> str: ...


@provider(gives=Outbox)
class Smtp:
    def send(self) -> str:
        return "smtp"


@unit
class Newsletter:
    outbox: Outbox


async def test_a_class_that_says_it_gives_a_protocol_is_found_by_it():
    app = App(Newsletter, config={})
    assert app._graph.values[app._graph.units[Newsletter]].outbox.send() == "smtp"


class Mailbox(Protocol):
    def send(self) -> str: ...


class Structural:
    """Has the same method, but says nothing. Nothing is guessed."""

    def send(self) -> str:
        return "x"


@unit
class ReadsMailbox:
    box: Mailbox


def test_a_protocol_with_no_declared_provider_is_refused():
    with pytest.raises(StartupError, match="no provider says it gives Mailbox"):
        App(ReadsMailbox, provide=[Structural()], config={})


def test_a_provider_that_says_it_gives_an_interface_must_have_its_members():
    with pytest.raises(StartupError, match="says it gives Outbox, but has no send"):

        @provider(gives=Outbox)
        class Empty:
            pass

        App(Newsletter, provide=[Empty], config={})


# Rule 5: replace in tests, like @TestInstallIn


class Wire(Protocol):
    def send(self) -> str: ...


@provider
async def live_wire() -> AsyncIterator[Wire]:
    LOG.append("open live")
    yield Smtp()
    LOG.append("close live")


@provider(gives=Wire)
class FakeWire:
    def send(self) -> str:
        return "fake"


@unit
class Sender:
    wire: Wire


async def test_a_replacement_takes_the_place_and_the_replaced_one_never_opens():
    LOG.clear()
    app = App(Sender, replace=[FakeWire], config={})
    async with app._graph.running():
        assert app._graph.values[app._graph.units[Sender]].wire.send() == "fake"
    assert "open live" not in LOG


@provider(name="nobody")
class Nobody:
    pass


def test_a_replacement_that_matches_nothing_is_an_error():
    with pytest.raises(StartupError, match="replace=Nobody matches 0 providers of Nobody named 'nobody'"):
        App(Stamp, replace=[Nobody], config={})


# Rule 6: all of a kind, like @IntoSet


class Check:
    name = ""


@provider
class DbCheck(Check):
    name = "db"


@provider
class CacheCheck(Check):
    name = "cache"


@unit
class Health:
    checks: list[Check]


class Dial:
    pass


@unit
class NoDials:
    dials: list[Dial]


@unit
class OptionalDials:
    dials: list[Dial] = []  # noqa: RUF012 - a default the framework keeps when nothing matches


async def test_a_list_gets_every_provider_of_the_type_in_order():
    app = App(Health, config={})
    async with app._graph.running():
        health = app._graph.values[app._graph.units[Health]]
        assert [check.name for check in health.checks] == ["db", "cache"]


def test_an_empty_list_is_refused_unless_a_default_allows_it():
    with pytest.raises(StartupError, match="NoDials.dials needs every Dial, but nothing provides it"):
        App(NoDials, config={})
    optional = App(OptionalDials, config={})
    assert optional._graph.values[optional._graph.units[OptionalDials]].dials == []


# Scopes: a request value never reaches an app value, also through a list, a name or a constructor


@provider(scope="request")
class Turn:
    pass


@unit
class Ledger:
    turn: Turn


class Tick:
    pass


@provider(scope="request")
class TickNow(Tick):
    pass


@unit
class Board:
    ticks: list[Tick]


@provider
class Holder:
    def __init__(self, turn: Turn) -> None:
        self.turn = turn


@unit
class Keeper:
    holder: Holder


def test_a_request_value_cannot_reach_an_app_value():
    with pytest.raises(StartupError, match="Ledger.turn needs Turn, which exists only during one request"):
        App(Ledger, config={})
    with pytest.raises(StartupError, match="Board.ticks needs every Tick: TickNow .* exists only during one request"):
        App(Board, config={})
    with pytest.raises(StartupError, match="Holder.turn needs Turn, which exists only during one request"):
        App(Keeper, config={})


# Security: a client never sends a value that a provider gives


def test_a_body_parameter_of_a_provided_type_is_refused():
    @unit
    class Leak:
        @query(public=True)
        def get(self, pool: Pool) -> str:
            return "x"

    with pytest.raises(StartupError, match="which pool provides"):
        App(Leak, config={})


def test_a_body_parameter_of_a_named_type_is_refused():
    @unit
    class Leak:
        @query(public=True)
        def get(self, reports: Annotated[Pool, Named("reports")]) -> str:
            return "x"

    with pytest.raises(StartupError, match=r"Leak\.get\(reports\) is a typing\.Annotated"):
        App(Leak, config={})


def test_a_body_list_of_a_provided_type_is_refused():
    @unit
    class Leak:
        @query(public=True)
        def get(self, checks: list[Check]) -> str:
            return "x"

    with pytest.raises(StartupError, match="which DbCheck provides"):
        App(Leak, config={})


def test_a_body_parameter_of_a_protocol_is_refused():
    @unit
    class Leak:
        @query(public=True)
        def get(self, wire: Wire) -> str:
            return "x"

    with pytest.raises(StartupError, match="which live_wire provides"):
        App(Leak, config={})


# A real request: a request-scoped provider with yield is opened and closed around it


@unit
class Shelf:
    @query(public=True)
    async def look(self, session: Inject[Session]) -> str:
        return session.pool.name


async def test_a_request_scoped_provider_opens_and_closes_around_each_request(tls):
    LOG.clear()
    app = App(Shelf, config={})
    async with app.serve(**tls.files) as server:
        assert (await tls.get(server.port, "/shelf/look")).json == "main"
        assert LOG == ["open pool", "open session", "close session"]
    assert LOG == ["open pool", "open session", "close session", "close pool"]


# Flavors: @provider(flavor=...) chooses by the active flavor, which is read once at start


class Gateway:
    def __init__(self, name: str) -> None:
        self.name = name


@provider(flavor="dev")
def fake_gateway() -> Gateway:
    return Gateway("fake")


@provider(flavor="release")
async def real_gateway() -> AsyncIterator[Gateway]:
    LOG.append("open real")
    yield Gateway("real")
    LOG.append("close real")


@provider
class Audit:
    """Used in every flavor."""


@unit
class Pay:
    gateway: Gateway
    audit: Audit


def use(monkeypatch, flavor: str) -> None:
    monkeypatch.setenv("VECTOR_FLAVOR", flavor)


async def test_dev_gets_the_dev_provider_and_the_release_one_is_never_opened(monkeypatch):
    use(monkeypatch, "dev")
    LOG.clear()
    app = App(Pay, config={})
    async with app._graph.running():
        pay = app._graph.values[app._graph.units[Pay]]
        assert pay.gateway.name == "fake"
        assert pay.audit is not None
    assert "open real" not in LOG


async def test_release_gets_the_release_provider_and_closes_it(monkeypatch):
    use(monkeypatch, "release")
    LOG.clear()
    app = App(Pay, config={})
    async with app._graph.running():
        assert app._graph.values[app._graph.units[Pay]].gateway.name == "real"
        assert LOG == ["open real"]
    assert LOG == ["open real", "close real"]


def test_a_flavor_without_a_provider_refuses_to_start_and_lists_the_flavors(monkeypatch):
    use(monkeypatch, "uat")
    with pytest.raises(StartupError, match=r"Pay\.gateway needs Gateway, but there is no provider in the flavor 'uat'\. "
                                             r"Providers exist for: dev, release"):
        App(Pay, config={})


def test_an_explicit_value_for_another_flavor_is_refused(monkeypatch):
    @provider(flavor="release")
    class ReleaseOnly:
        pass

    use(monkeypatch, "dev")
    with pytest.raises(StartupError, match="ReleaseOnly is for the flavor release, not 'dev'"):
        App(Pay, provide=[ReleaseOnly], config={})


def test_a_bad_flavor_is_refused_when_the_decorator_runs():
    for bad in ("staging", [], (), ("dev", "nope")):
        with pytest.raises(ValueError, match="flavor is one of dev, uat, release"):
            provider(flavor=bad)


class Rule:
    name = ""


@provider
class PlainRule(Rule):
    name = "plain"


@provider(flavor="dev")
class DevRule(Rule):
    name = "dev"


@provider(flavor="release")
class ReleaseRule(Rule):
    name = "release"


@unit
class FlavorRules:
    rules: list[Rule]


async def test_a_list_holds_only_the_active_flavor(monkeypatch):
    use(monkeypatch, "dev")
    app = App(FlavorRules, config={})
    async with app._graph.running():
        rules = app._graph.values[app._graph.units[FlavorRules]].rules
        assert [rule.name for rule in rules] == ["plain", "dev"]


class Store:
    pass


@provider(flavor="release")
async def real_store() -> AsyncIterator[Store]:
    LOG.append("open store")
    yield Store()
    LOG.append("close store")


@provider(flavor="dev", gives=Store)
class FakeStore(Store):
    pass


@unit
class Shop:
    store: Store


async def test_a_replacement_wins_in_every_flavor(monkeypatch):
    use(monkeypatch, "release")
    LOG.clear()
    app = App(Shop, replace=[FakeStore], config={})
    async with app._graph.running():
        assert isinstance(app._graph.values[app._graph.units[Shop]].store, FakeStore)
    assert "open store" not in LOG


class Route:
    name = ""


@provider(flavor="dev")
class DevRoute(Route):
    name = "dev"


@provider(flavor="release")
class ReleaseRoute(Route):
    name = "release"


@provider(flavor="uat")
def uat_route() -> Route:
    route = Route()
    route.name = "uat"
    return route


@unit
class Router:
    route: Route


@pytest.mark.parametrize("flavor", ["dev", "uat", "release"])
async def test_each_flavor_gets_its_own_class_or_function(monkeypatch, flavor):
    use(monkeypatch, flavor)
    app = App(Router, config={})
    async with app._graph.running():
        assert app._graph.values[app._graph.units[Router]].route.name == flavor


class Cloud:
    pass


class Cart:
    pass


@provider(flavor="dev")
class DevCart(Cart):
    pass


@provider(flavor="release")
class ReleaseCart(Cart):
    def __init__(self, cloud: Cloud) -> None:
        self.cloud = cloud


@unit
class Shopping:
    cart: Cart


def test_a_provider_of_another_flavor_needs_nothing_from_this_one(monkeypatch):
    use(monkeypatch, "dev")
    app = App(Shopping, config={})
    assert isinstance(app._graph.values[app._graph.units[Shopping]].cart, DevCart)
    use(monkeypatch, "release")
    with pytest.raises(StartupError, match="ReleaseCart.cloud needs Cloud, but nothing provides it"):
        App(Shopping, config={})


def test_explain_shows_where_an_automatic_provider_was_found():
    from vector2.api.explain import explain

    text = explain(App(Stamp, config={}))
    assert "Clock" in text
    assert "test_injection.py:" in text


def test_the_native_manifest_carries_only_the_active_flavor(monkeypatch):
    from vector2.cli.native_build import build_manifest

    use(monkeypatch, "dev")
    manifest = build_manifest(App(Pay, config={}), "app")
    assert manifest["flavor"] == "dev"
    assert "real_gateway" not in repr(manifest)


class Tone:
    pass


@provider(flavor="dev")
class DevTone(Tone):
    pass


@unit
class Chime:
    tone: Tone


def test_a_flavored_match_is_not_chosen_over_an_explicit_value_by_guess(monkeypatch):
    use(monkeypatch, "dev")
    with pytest.raises(StartupError, match="Chime.tone needs Tone, but there is more than one: Tone, DevTone"):
        App(Chime, provide=[Tone()], config={})
