"""Where `@paid` may stand. A mark that would do nothing, or a route that would run
without its step, stops the start. Needs the module `payments` installed and
VECTOR2_TEST_PAYMENTS set; otherwise it is skipped."""

import os
from typing import Annotated

import pytest

if not os.environ.get("VECTOR2_TEST_PAYMENTS"):
    pytest.skip("VECTOR2_TEST_PAYMENTS is not set", allow_module_level=True)

from vector2 import App, Caller, Download, File, Media, StartupError, command, stream, unit  # noqa: E402
from vector2.payments import paid  # noqa: E402

PLAIN = """[server]
http_tcp = true
"""


@unit
class Above:
    @paid("0.01")
    @command(path="/above")
    async def make(self) -> str:
        return "made"


@unit
class Below:
    @command(path="/below")
    @paid("0.01")
    async def make(self) -> str:
        return "made"


@pytest.mark.parametrize("shop", [Above, Below])
async def test_a_paid_route_without_its_module_stops_the_start(serving, shop):
    with pytest.raises(StartupError, match="payments"):
        async with serving(App(shop, config=PLAIN, tokens={"a": Caller("acme", "ann")})):
            pass


@pytest.mark.parametrize("answer", [File, Download, File | Download])
def test_a_paid_file_is_refused_at_the_start(answer):
    @unit
    class Files:
        @paid("0.01")
        @command(path="/file")
        async def make(self) -> answer:
            return File.of(b"x", "a.txt")

    with pytest.raises(StartupError, match="link to the file"):
        App(Files, config=PLAIN)


async def test_paid_bytes_are_fine():
    @unit
    class Pictures:
        @paid("0.01")
        @command(path="/picture")
        async def make(self) -> Annotated[bytes, Media("image/png")]:
            return b"x"

    # Made without an error: only at the start the module is missed here.
    App(Pictures, config=PLAIN, tokens={"a": Caller("acme", "ann")})


def test_a_paid_method_that_is_no_route_is_refused():
    @unit
    class Lost:
        @paid("0.01")
        async def make(self) -> str:
            return "made"

    with pytest.raises(StartupError, match="not a route"):
        App(Lost, config=PLAIN)


def test_a_paid_method_of_a_service_is_refused():
    class Answers:
        @paid("0.01")
        async def make(self) -> str:
            return "made"

    @unit
    class Desk:
        answers: Answers

        @command(path="/ask")
        async def ask(self) -> str:
            return await self.answers.make()

    with pytest.raises(StartupError, match="no route of a unit"):
        App(Desk, provide=[Answers], config=PLAIN)


def test_a_paid_stream_is_refused():
    with pytest.raises(StartupError, match="async def"):

        @unit
        class Ticker:
            @stream(path="/ticks")
            @paid("0.01")
            async def ticks(self):
                yield "tick"

        App(Ticker, config=PLAIN)
