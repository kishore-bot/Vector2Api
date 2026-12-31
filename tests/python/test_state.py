"""`@state`: one computation for all readers of a key, a new value after each
event, the tenant always in the key, and a wrong app does not start."""

import asyncio
import json
from dataclasses import dataclass

import pytest

from vector2 import App, Caller, Flow, Send, StartupError, _state, command, event, query, service, state, stream, unit
from conftest import TCP

TOKENS = {
    "a": Caller("acme", "u1", ()),
    "b": Caller("acme", "u2", ()),
    "g": Caller("globex", "u1", ()),
}


@event
@dataclass
class Changed:
    amount: int


@dataclass
class Total:
    value: int
    runs: int


@service
class Book:
    changed: Send[Changed]

    def __init__(self) -> None:
        self.values: dict[str, int] = {}
        self.runs = 0


# What the slow states did, in order.
LOG: list[str] = []


async def noted(seconds: float) -> None:
    LOG.append("run")
    try:
        await asyncio.sleep(seconds)
    except asyncio.CancelledError:
        LOG.append("cancelled")
        raise


@unit
class Slow:
    changed: Send[Changed]

    def __init__(self) -> None:
        self.number = 0

    @state(on=Changed, at_most=0.01)
    async def long_run(self) -> int:
        await noted(30)
        return 0

    @state(on=Changed, at_most=3600)
    async def long_pause(self) -> int:
        await noted(0)
        return 0

    @state(on=Changed, at_most=0.01)
    async def numbered(self) -> int:
        await noted(0.1)
        self.number += 1
        return self.number

    async def left(self, reading) -> list[str]:
        """Closes the only reader, and says what became of the computation."""
        await asyncio.sleep(0.05)
        reading.close()
        await asyncio.sleep(0.05)
        return [*LOG, str(len(_state._tasks))]

    @command
    async def leave_a_run(self) -> list[str]:
        LOG.clear()
        return await self.left(self.long_run.flow())

    @command
    async def leave_a_pause(self) -> list[str]:
        LOG.clear()
        return await self.left(self.long_pause.flow())

    @command
    async def first_leaves(self) -> list[int]:
        first, second = self.numbered.flow(), self.numbered.flow()
        found = [await anext(first), await anext(second)]
        first.close()
        await self.changed(Changed(1))
        found.append(await anext(second))
        second.close()
        return found

    @command
    async def three_events(self) -> int:
        """Events that come during one run give exactly one more run."""
        LOG.clear()
        reading = self.numbered.flow()
        await asyncio.sleep(0.03)
        for amount in range(3):
            await self.changed(Changed(amount))
        await asyncio.sleep(0.5)
        reading.close()
        return LOG.count("run")


@unit
class Totals:
    book: Book
    changed: Send[Changed]

    @state(on=Changed, at_most=0.01)
    async def total(self, name: str, add: int = 0) -> Total:
        self.book.runs += 1
        await asyncio.sleep(0.02)
        return Total(self.book.values.get(name, 0) + add, self.book.runs)

    @state(on=(Changed,), shared=True, at_most=0.01)
    async def size(self) -> int:
        return len(self.book.values)

    @state(on=Changed)
    async def broken(self) -> int:
        raise ValueError("no")

    @command
    async def put(self, name: str, value: int) -> int:
        self.book.values[name] = value
        await self.changed(Changed(value))
        return value

    @command
    async def touch(self) -> int:
        await self.changed(Changed(0))
        return 0

    @query
    async def now(self, name: str) -> Total:
        return await self.total(name)

    @stream
    def live(self, name: str) -> Flow[Total]:
        return self.total.flow(name)

    @stream
    def sizes(self) -> Flow[int]:
        return self.size.flow()

    @query
    async def two(self, name: str) -> list[int]:
        """Two readers of one key, and one of another argument."""
        first, second = self.total.flow(name), self.total.flow(name=name, add=0)
        other = self.total.flow(name, 1)
        found = [(await anext(first)).runs, (await anext(second)).runs, (await anext(other)).value]
        for one in (first, second, other):
            one.close()
        return found

    @query
    async def error(self) -> str:
        try:
            await anext(self.broken.flow())
        except ValueError as error:
            return str(error)
        return ""


def app() -> App:
    return App(Totals, tokens=TOKENS, config=TCP)


async def open_stream(client, path: str, token: str):
    connection = await asyncio.to_thread(client.open, "GET", path, None, client.bearer(token))
    response = await asyncio.to_thread(connection.getresponse)
    assert response.status == 200

    async def value():
        while not (line := await asyncio.to_thread(response.readline)).strip():
            assert line, "the stream ended"
        return json.loads(line)

    return connection, value


async def put(client, token: str, value: int) -> None:
    await client.call("POST", f"/totals/put?name=x&value={value}", None, client.bearer(token))


async def test_a_call_computes_once_and_keeps_nothing(serving):
    async with serving(app()) as (client, _):
        first = (await client.call("GET", "/totals/now?name=x", None, client.bearer("a"))).json
        second = (await client.call("GET", "/totals/now?name=x", None, client.bearer("a"))).json
        assert second["runs"] == first["runs"] + 1


async def test_the_first_value_comes_at_once_and_a_new_one_after_an_event(serving):
    async with serving(app()) as (client, _):
        connection, value = await open_stream(client, "/totals/live?name=x", "a")
        try:
            assert (await value())["value"] == 0
            await put(client, "a", 5)
            assert (await value())["value"] == 5
        finally:
            connection.close()


async def test_readers_of_one_key_share_one_computation(serving):
    async with serving(app()) as (client, _):
        runs, again, other = (await client.call("GET", "/totals/two?name=x", None, client.bearer("a"))).json
        assert runs == again and other == 1


async def test_an_equal_value_is_not_sent_again(serving):
    async with serving(app()) as (client, _):
        connection, value = await open_stream(client, "/totals/sizes", "a")
        try:
            assert await value() == 0
            await client.call("POST", "/totals/touch", None, client.bearer("a"))
            await asyncio.sleep(0.1)
            await put(client, "a", 1)
            assert await value() == 1
        finally:
            connection.close()


async def test_events_of_another_tenant_compute_nothing(serving):
    async with serving(app()) as (client, _):
        connection, value = await open_stream(client, "/totals/live?name=x", "a")
        try:
            first = await value()
            await put(client, "g", 7)
            await asyncio.sleep(0.1)
            await put(client, "a", 3)
            assert await value() == {"value": 3, "runs": first["runs"] + 1}
        finally:
            connection.close()


async def test_an_error_reaches_the_reader(serving):
    async with serving(app()) as (client, _):
        for _ in range(2):
            assert (await client.call("GET", "/totals/error", None, client.bearer("a"))).json == "no"


async def test_too_many_readers_of_a_key_are_refused(serving):
    limited = App(Totals, tokens=TOKENS, config=TCP + "[limits]\nstate_readers = 1\n")
    async with serving(limited) as (client, _):
        assert (await client.call("GET", "/totals/two?name=x", None, client.bearer("a"))).status == 503


@pytest.mark.parametrize(("path", "log"), [("leave-a-run", ["run", "cancelled"]), ("leave-a-pause", ["run"])])
async def test_the_computation_ends_with_its_last_reader(serving, path, log):
    async with serving(App(Slow, tokens=TOKENS, config=TCP)) as (client, _):
        found = (await client.call("POST", f"/slow/{path}", None, client.bearer("a"))).json
        assert found == [*log, "0"]


async def test_the_computation_stays_while_another_reader_does(serving):
    async with serving(App(Slow, tokens=TOKENS, config=TCP)) as (client, _):
        found = (await client.call("POST", "/slow/first-leaves", None, client.bearer("a"))).json
        assert found == [1, 1, 2]


async def test_events_during_a_run_give_one_more_run(serving):
    async with serving(App(Slow, tokens=TOKENS, config=TCP)) as (client, _):
        assert (await client.call("POST", "/slow/three-events", None, client.bearer("a"))).json == 2


@unit
class NoEvents:
    @state
    async def value(self) -> int:
        return 1


@unit
class NotAsync:
    @state(on=Changed)
    def value(self) -> int:
        return 1


@unit
class NotEvent:
    @state(on=int)
    async def value(self) -> int:
        return 1


@unit
class Secretly:
    @state(on=Changed)
    async def value(self, who: Caller) -> int:
        return 1


@unit
class Passes:
    changed: Flow[Changed]

    @stream
    def live(self) -> Flow[Total]:
        return self.changed


@pytest.mark.parametrize(
    ("units", "text"),
    [
        (NoEvents, "say when to compute again"),
        (NotAsync, "async def"),
        (NotEvent, "not an event"),
        (Secretly, "values only"),
        (Passes, "what a @state answers"),
    ],
)
def test_a_wrong_state_does_not_start(units, text):
    with pytest.raises(StartupError, match=text):
        App(units, config=TCP)


async def test_the_stop_of_one_app_leaves_the_states_of_another(serving):
    async with serving(app()) as (client, _):
        connection, value = await open_stream(client, "/totals/live?name=x", "a")
        assert (await value())["value"] == 0
        async with serving(app()):
            pass
        await put(client, "a", 3)
        assert (await asyncio.wait_for(value(), 5))["value"] == 3
        connection.close()
