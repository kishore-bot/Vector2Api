"""Wiring: what a unit asks for is found, or the app refuses to start with a
message that says what to change."""

from typing import Annotated, Protocol

import pytest

from vector2 import App, Named, StartupError, provider, query, unit
from conftest import TCP


class Clock:
    def now(self) -> str:
        return "real"


@provider
class RealClock(Clock):
    pass


class FakeClock(RealClock):
    def now(self) -> str:
        return "fake"


class Pool:
    def __init__(self, name: str):
        self.name = name


@provider(name="reports")
def reports_pool() -> Pool:
    return Pool("reports")


@provider(name="archive")
def archive_pool() -> Pool:
    return Pool("archive")


class Plugin:
    def __init__(self, name: str):
        self.name = name


@provider
def first_plugin() -> Plugin:
    return Plugin("first")


@provider
def second_plugin() -> Plugin:
    return Plugin("second")


@unit
class Dashboard:
    clock: Clock
    reports: Annotated[Pool, Named("reports")]
    plugins: list[Plugin]

    @query(public=True)
    def time(self) -> str:
        return self.clock.now()

    @query(public=True)
    def pool(self) -> str:
        return self.reports.name

    @query(public=True)
    def plugins_seen(self) -> str:
        return ",".join(sorted(plugin.name for plugin in self.plugins))


async def test_found_by_type_name_and_list(serving):
    app = App(Dashboard, config=TCP)
    async with serving(app) as (client, _):
        assert (await client.call("GET", "/dashboard/time")).text == '"real"'
        assert (await client.call("GET", "/dashboard/pool")).text == '"reports"'
        assert (await client.call("GET", "/dashboard/plugins-seen")).text == '"first,second"'


async def test_replace_swaps_a_provider_for_a_fake(serving):
    app = App(Dashboard, replace=[FakeClock], config=TCP)
    async with serving(app) as (client, _):
        assert (await client.call("GET", "/dashboard/time")).text == '"fake"'


def test_replace_that_matches_nothing_is_refused():
    class Stranger(Clock):
        pass

    with pytest.raises(StartupError, match="must match exactly one"):
        App(Dashboard, replace=[Stranger], config=TCP)


class NotProvided:
    pass


@unit
class NeedsMissing:
    other: NotProvided

    @query(public=True)
    def ping(self) -> str:
        return "pong"


def test_missing_provider_names_the_type():
    with pytest.raises(StartupError, match="nothing provides it"):
        App(NeedsMissing, config=TCP)


@unit
class NeedsUnnamedPool:
    pool: Pool

    @query(public=True)
    def ping(self) -> str:
        return "pong"


def test_unnamed_ask_with_only_named_providers_lists_the_names():
    with pytest.raises(StartupError, match="Names here: archive, reports"):
        App(NeedsUnnamedPool, config=TCP)


class Twice:
    pass


@provider
class TwinA(Twice):
    pass


@provider
class TwinB(Twice):
    pass


@unit
class NeedsTwice:
    twin: Twice

    @query(public=True)
    def ping(self) -> str:
        return "pong"


def test_two_providers_for_one_type_are_refused():
    with pytest.raises(StartupError, match="more than one"):
        App(NeedsTwice, config=TCP)


class Left:
    pass


class Right:
    pass


@provider
class LeftPart(Left):
    def __init__(self, right: Right):
        self.right = right


@provider
class RightPart(Right):
    def __init__(self, left: Left):
        self.left = left


@unit
class Loop:
    left: Left

    @query(public=True)
    def ping(self) -> str:
        return "pong"


def test_a_circle_of_providers_is_refused():
    with pytest.raises(StartupError, match="circle"):
        App(Loop, config=TCP)


@provider(scope="request")
class RequestOnly:
    pass


@provider
class NeedsRequestValue:
    def __init__(self, value: RequestOnly):
        self.value = value


@unit
class AppScopeAsksRequest:
    value: NeedsRequestValue

    @query(public=True)
    def ping(self) -> str:
        return "pong"


def test_request_scope_in_app_scope_is_refused():
    with pytest.raises(StartupError, match="exists only during one request"):
        App(AppScopeAsksRequest, config=TCP)


class Flavored:
    pass


@provider(flavor="release")
class ReleaseOnly(Flavored):
    pass


@unit
class NeedsFlavored:
    part: Flavored

    @query(public=True)
    def ping(self) -> str:
        return "pong"


def test_provider_of_another_flavor_is_refused_in_dev(monkeypatch):
    monkeypatch.delenv("VECTOR_FLAVOR", raising=False)
    with pytest.raises(StartupError, match="flavor 'dev'"):
        App(NeedsFlavored, config=TCP)


class Shared:
    pass


@provider(flavor=("dev", "uat"))
class DevShared(Shared):
    pass


@unit
class NeedsShared:
    part: Shared

    @query(public=True)
    def ping(self) -> str:
        return "pong"


async def test_provider_listing_the_flavor_in_use_is_found(serving, monkeypatch):
    monkeypatch.delenv("VECTOR_FLAVOR", raising=False)
    app = App(NeedsShared, config=TCP)
    async with serving(app) as (client, _):
        assert (await client.call("GET", "/needs-shared/ping")).text == '"pong"'


class Greeter(Protocol):
    def hello(self) -> str: ...


@provider(gives=Greeter)
class English:
    def hello(self) -> str:
        return "hello"


@unit
class NeedsGreeter:
    greeter: Greeter

    @query(public=True)
    def say(self) -> str:
        return self.greeter.hello()


async def test_gives_lets_a_protocol_find_its_provider(serving):
    app = App(NeedsGreeter, config=TCP)
    async with serving(app) as (client, _):
        assert (await client.call("GET", "/needs-greeter/say")).text == '"hello"'


def test_gives_names_a_class_that_does_not_implement_it():
    @provider(gives=Greeter)
    class Silent:
        pass

    with pytest.raises(StartupError, match="but has no hello"):
        App(NeedsGreeter, provide=[Silent], config=TCP)
