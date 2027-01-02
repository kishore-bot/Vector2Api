"""What a developer writes and the engine cannot use stops the start with a message.
Before, each of these was ignored without a word: no check, no route, no handler."""

from dataclasses import dataclass
from typing import Annotated
from uuid import UUID

import pytest

from vector2 import App, Call, Caller, Feature, MaxLen, MinLen, Range, Upload, command, on_error, on_success, query, service, unit
from vector2.errors import NotFound, StartupError, Unavailable, VectorError


def other_library(name, module="annotated_types"):
    """A rule as `annotated_types`, `pydantic` or `fastapi` make it: an object of a class of theirs."""
    return type(name, (), {"__module__": module})()


def app_with(hint):
    def read(self, number) -> int:
        return number

    read.__annotations__["number"] = hint

    @unit(path="/n")
    class Numbers:
        one = query(path="/one", public=True)(read)

    return App(Numbers)


@pytest.mark.parametrize(("name", "module"), [
    ("Gt", "annotated_types"), ("FieldInfo", "pydantic.fields"), ("Meta", "msgspec"), ("Depends", "fastapi.params"),
])
def test_a_rule_of_another_library_is_refused(name, module) -> None:
    with pytest.raises(StartupError, match=rf"{name} of {module.split('.')[0]} checks nothing here.*Range"):
        app_with(Annotated[int, other_library(name, module)])


def test_it_is_refused_in_a_body_too() -> None:
    @dataclass
    class New:
        size: Annotated[int, other_library("Gt")]

    @unit(path="/n")
    class Numbers:
        @command(path="/one", public=True)
        def one(self, new: New) -> int:
            return new.size

    with pytest.raises(StartupError, match="New.size.*checks nothing here"):
        App(Numbers)


@pytest.mark.parametrize("rule", [Range, MinLen, MaxLen])
def test_a_rule_without_its_brackets_is_refused(rule) -> None:
    with pytest.raises(StartupError, match=rf"write {rule.__name__}\(...\)"):
        app_with(Annotated[int, rule])


def test_a_note_of_your_own_stays_a_note() -> None:
    """Python says that what a library does not know in `Annotated` is ignored."""
    class Unit:
        pass

    app_with(Annotated[int, "metres", Unit(), Unit, Range(1, 9)])


@pytest.mark.parametrize("mark", [query, command])
def test_a_route_in_a_service_is_refused(mark) -> None:
    @service
    class Prices:
        @mark(path="/all", public=True)
        def all(self) -> int:
            return 1

    @unit(path="/shop")
    class Shop:
        prices: Prices

        @query(path="/one", public=True)
        def one(self) -> int:
            return 1

    with pytest.raises(StartupError, match=r"Prices.all is a route, but Prices is no @unit"):
        App(Shop, provide=[Prices])


def test_a_second_on_error_is_refused() -> None:
    @unit(path="/shop")
    class Shop:
        @on_error(NotFound)
        @on_error(TimeoutError)
        def fault(self, error: Exception) -> VectorError:
            return Unavailable("later")

        @query(path="/one", public=True)
        def one(self) -> int:
            return 1

    with pytest.raises(StartupError, match=r"Shop.fault has @on_error twice.*@on_error\(A, B\)"):
        App(Shop)


def test_a_second_on_success_is_refused() -> None:
    @unit(path="/shop")
    class Shop:
        @query(path="/one", public=True)
        def one(self) -> int:
            return 1

        @query(path="/two", public=True)
        def two(self) -> int:
            return 2

        @on_success(one)
        @on_success(two)
        async def heard(self) -> None: ...

    with pytest.raises(StartupError, match=r"Shop.heard has @on_success twice.*a method for each route"):
        App(Shop)


@pytest.mark.parametrize("hint", [Call, Caller, Caller | None, int, UUID])
def test_the_first_parameter_of_on_error_is_the_error(hint) -> None:
    def fault(self, error) -> VectorError:
        return Unavailable("later")

    fault.__annotations__["error"] = hint

    @unit(path="/shop")
    class Shop:
        wrong = on_error(TimeoutError)(fault)

        @query(path="/one", public=True)
        def one(self) -> int:
            return 1

    with pytest.raises(StartupError, match=r"the first parameter after self is the error"):
        App(Shop)


@pytest.mark.parametrize("hint", [TimeoutError, Exception, TimeoutError | ConnectionError, None])
def test_a_right_first_parameter_stays_right(hint) -> None:
    def fault(self, error) -> VectorError:
        return Unavailable("later")

    if hint is not None:
        fault.__annotations__["error"] = hint

    @unit(path="/shop")
    class Shop:
        right = on_error(TimeoutError, ConnectionError)(fault)

        @query(path="/one", public=True)
        def one(self) -> int:
            return 1

    App(Shop)


@pytest.mark.parametrize(("wrap", "said"), [
    (lambda one: one, r"Hello .*it is no unit. Write @unit above the class"),
    (Feature, r"Hello is not a @unit or a @service"),
])
def test_a_class_without_unit_is_told_so(wrap, said) -> None:
    class Hello:
        @query(public=True)
        def world(self) -> str:
            return "hello"

    with pytest.raises(StartupError, match=said):
        App(wrap(Hello))


def test_a_file_in_a_body_that_is_no_form_says_form() -> None:
    @dataclass
    class New:
        title: str
        file: Upload

    @unit(path="/notes")
    class Notes:
        @command(path="/", public=True)
        async def add(self, new: New) -> int:
            return 1

    with pytest.raises(StartupError, match=r"New.file: a file comes in a form.*Annotated\[New, Form\(\)\]"):
        App(Notes)


def test_a_value_that_is_no_class_is_told_so() -> None:
    with pytest.raises(StartupError, match="3 stands where the app names its units"):
        App(3)
