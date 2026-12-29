"""`@cached` above `@db`: it only marks, and refuses what cannot be kept. No
database: the functions are declared, never loaded."""

import functools

import pytest

from vector2.db import cached, db
from vector2.db.decorator import DECLARED_ATTR
from vector2.errors import StartupError


def declared() -> object:
    @db
    def open_tasks(self, project: int) -> list[int]: ...

    return open_tasks


def test_the_mark_gives_back_the_same_function() -> None:
    function = declared()
    assert cached(seconds=60)(function) is function
    assert getattr(function, DECLARED_ATTR).seconds == 60


@pytest.mark.parametrize("seconds", [None, 0, -1, 86_401, 1.5, True, "60"])
def test_seconds_must_be_a_whole_number_of_at_most_a_day(seconds: object) -> None:
    with pytest.raises(StartupError, match="open_tasks"):
        cached(seconds=seconds)(declared())


def test_without_brackets_is_refused_with_the_name() -> None:
    with pytest.raises(StartupError, match="open_tasks"):
        cached(declared())


def test_below_db_or_without_it_is_refused_with_the_name() -> None:
    def open_tasks(self) -> int: ...

    with pytest.raises(StartupError, match="open_tasks"):
        cached(seconds=60)(open_tasks)


def test_above_another_decorator_is_refused() -> None:
    function = declared()

    @functools.wraps(function)
    async def wrapper(self):
        return await function(self)

    with pytest.raises(StartupError, match="open_tasks"):
        cached(seconds=60)(wrapper)


def test_twice_is_refused() -> None:
    function = cached(seconds=60)(declared())
    with pytest.raises(StartupError, match="twice"):
        cached(seconds=5)(function)
