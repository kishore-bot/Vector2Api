"""A start or stop mark that can never run is refused, when the app starts and
by `vector2 check`."""

import subprocess
import sys

import pytest

from vector2 import App, StartupError, on_start, provider, query, unit
from conftest import TCP

HEAD = """from vector2 import App, on_start, on_stop, provider, query, service, unit


@unit
class Shop:
    @query(public=True)
    def ping(self) -> str:
        return "ok"

"""
UNUSED = """
@service
class Stock:
    @on_start
    async def load(self) -> None:
        pass


app = App(Shop)
"""
PLAIN = """
class Cache:
    @on_stop
    async def flush(self) -> None:
        pass


app = App(Shop)
"""
OUTSIDE = """
@on_start
async def warm_up() -> None:
    pass


app = App(Shop)
"""
REQUEST = """
@provider(scope="request")
class Visit:
    @on_start
    async def up(self) -> None:
        pass


app = App(Shop, provide=[Visit])
"""
STATIC = """
@service
class Stock:
    @on_start
    @staticmethod
    async def load() -> None:
        pass


app = App(Shop, provide=[Stock])
"""
GIVES = """
from typing import Protocol


class Greeter(Protocol):
    def hello(self) -> str: ...


@provider(scope="request", gives=Greeter)
class English:
    @on_start
    async def up(self) -> None:
        pass

    def hello(self) -> str:
        return "hello"


app = App(Shop, provide=[English])
"""
FINE = """
class Warm:
    @on_start
    async def up(self) -> None:
        pass


@service
class Cache(Warm):
    pass


@service(flavor="release")
class Real:
    @on_start
    async def up(self) -> None:
        pass


@unit
class Unlisted:
    @on_start
    async def up(self) -> None:
        pass


@service
class Later:
    @on_start
    async def up(self) -> None:
        pass


class Smtp:
    @on_start
    async def up(self) -> None:
        pass


@provider(flavor="release")
def mail() -> Smtp:
    return Smtp()


@unit
class Post:
    mails: list[Smtp] = []


app = App(Shop, Post, provide=[Cache])
other = App(Shop, provide=[Later])
"""
REFUSED = {
    "unused": (UNUSED, "Stock.load is marked @on_start, but the app never makes Stock"),
    "plain": (PLAIN, "Cache.flush is marked @on_stop, but the app never makes Cache"),
    "outside": (OUTSIDE, "warm_up is marked @on_start, but is not a method of a class"),
    "request": (REQUEST, "Visit is made for each request, so @on_start never runs"),
    "gives": (GIVES, "English is made for each request, so @on_start never runs"),
    "static": (STATIC, "Stock.load: a start or stop hook is an `async def` method"),
}
START = """
import asyncio
from app import app


async def main():
    async with app.serve(port=0):
        print("served")


asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop)
"""


def project(folder, body):
    (folder / "vector.toml").write_text(TCP, encoding="utf-8")
    (folder / "app.py").write_text(HEAD + body, encoding="utf-8")


def run(folder, *arguments):
    done = subprocess.run([sys.executable, *arguments], cwd=folder, capture_output=True, text=True, timeout=60)
    return done.returncode, done.stdout + done.stderr


@pytest.mark.parametrize("case", REFUSED)
def test_check_and_start_refuse(tmp_path, case):
    body, message = REFUSED[case]
    project(tmp_path, body)
    code, text = run(tmp_path, "-m", "vector2", "check")
    assert code != 0 and message in text, text
    code, text = run(tmp_path, "-c", START)
    assert code != 0 and message in text and "served" not in text, text


def test_what_is_left_out_on_purpose_is_not_refused(tmp_path):
    project(tmp_path, FINE)
    code, text = run(tmp_path, "-m", "vector2", "check")
    assert "never" not in text, text
    code, text = run(tmp_path, "-c", START)
    assert code == 0 and "served" in text, text


def test_a_class_made_for_each_request_is_refused():
    @provider(scope="request")
    class Visit:
        @on_start
        async def up(self):
            pass

    @unit
    class Shop:
        @query(public=True)
        def ping(self) -> str:
            return "ok"

    with pytest.raises(StartupError, match="Visit.up: Visit is made for each request, so @on_start never runs"):
        App(Shop, provide=[Visit], config=TCP)


def test_a_provider_that_gives_such_a_class_for_each_request_is_refused():
    class Line:
        @on_start
        async def up(self):
            pass

    @provider(scope="request")
    def line() -> Line:
        return Line()

    @unit
    class Shop:
        @query(public=True)
        def ping(self) -> str:
            return "ok"

    with pytest.raises(StartupError, match="Line is made for each request"):
        App(Shop, provide=[line], config=TCP)


@pytest.mark.parametrize("given", ["function", "object"])
async def test_an_object_of_a_provider_or_given_ready_runs_its_hooks(serving, given):
    events: list[str] = []

    class Line:
        @on_start
        async def up(self):
            events.append("up")

    @provider
    def line() -> Line:
        return Line()

    @unit
    class Shop:
        line: Line

    async with serving(App(Shop, provide=[line if given == "function" else Line()], config=TCP)):
        assert events == ["up"]


@pytest.mark.parametrize("body, message", [(UNUSED, None), (OUTSIDE, "not a method of a class")])
def test_with_replace_only_a_function_outside_a_class_is_refused(tmp_path, body, message):
    extra = """
class Real:
    pass


@provider(gives=Real)
class Fake(Real):
    pass


app = App(Shop, provide=[Real], replace=[Fake])
"""
    project(tmp_path, body.replace("app = App(Shop)", extra))
    code, text = run(tmp_path, "-c", START)
    if message is None:
        assert code == 0 and "served" in text, text
    else:
        assert code != 0 and message in text, text
