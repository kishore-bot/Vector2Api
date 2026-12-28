"""How one `@around` ends: every way out of it, without a server."""

import asyncio

import pytest

from vector2._scopes import surrounded


def run(around, body):
    seen = []

    async def go():
        async with surrounded(lambda call: around(call, seen), "call"):
            seen.append("handler")
            body()

    try:
        asyncio.run(go())
    except BaseException as error:
        return seen, error
    return seen, None


async def plain(call, seen):
    seen.append(call)
    try:
        yield
    finally:
        seen.append("after")


async def silent(call, seen):
    try:
        yield
    except ValueError:
        seen.append("kept")


async def another(call, seen):
    try:
        yield
    except ValueError as error:
        raise KeyError("another") from error


async def twice(call, seen):
    try:
        yield
        yield
    finally:
        seen.append("closed")


async def none(call, seen):
    if seen:
        yield


def fails(error):
    def body():
        raise error

    return body


def test_it_runs_before_and_after():
    assert run(plain, lambda: None) == (["call", "handler", "after"], None)


@pytest.mark.parametrize("error", [ValueError("x"), StopIteration("x"), StopAsyncIteration("x"), RuntimeError("x")])
def test_the_error_of_the_handler_comes_out_as_it_is(error):
    if isinstance(error, StopIteration):
        # A coroutine cannot raise it: Python makes it a RuntimeError on the way out.
        seen, raised = run(plain, fails(error))
        assert raised.__cause__ is error and seen[-1] == "after"
        return
    assert run(plain, fails(error)) == (["call", "handler", "after"], error)


def test_an_error_that_is_kept_goes_on():
    error = ValueError("x")
    assert run(silent, fails(error)) == (["handler", "kept"], error)


def test_another_error_takes_its_place():
    _, raised = run(another, fails(ValueError("x")))
    assert isinstance(raised, KeyError) and isinstance(raised.__cause__, ValueError)


def test_two_yields_are_refused_and_closed():
    seen, raised = run(twice, lambda: None)
    assert isinstance(raised, RuntimeError) and "more than one" in str(raised) and seen == ["handler", "closed"]


def test_no_yield_is_refused_before_the_handler():
    seen, raised = run(none, lambda: None)
    assert isinstance(raised, RuntimeError) and "before its" in str(raised) and seen == []
