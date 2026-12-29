"""Work that runs later: mark an async method of a unit or a service with `@job`.

    @unit
    class Orders:
        @job(retries=5, deadline="1m", concurrency=4)
        async def send_receipt(self, order_id: str) -> None: ...

        @command
        async def pay(self, order_id: str) -> None:
            await self.send_receipt.later(order_id)

`later` stores the job in the transaction of the `@command`, so it is there when
the data is, or not at all. `await self.send_receipt(order_id)` still runs the
method at once. A job runs at least once: after a crash it may run twice, with
the same `job_id()`.

Many jobs at once are a batch: `await self.send_receipt.batch([(a,), (b,)],
then=self.done)`. Work in several steps that can be taken back is a saga: a class
marked `@saga` whose `@step` methods are started with
`await self.checkout.reserve.start(order_id)`.

Only declarations live here. The module `jobs`, in Rust, stores, takes, retries
and schedules; the engine runs the method."""

from collections.abc import Awaitable, Callable, Coroutine, Iterable
from typing import Any, Concatenate, Literal, Protocol, overload

from vector2 import _loop
from vector2.jobs._batch import BatchEnd, BatchFailure, BatchProgress, batch_progress, cancel_batch
from vector2.jobs._later import job_id, prepare
from vector2.jobs._mark import mark
from vector2.jobs._saga import saga
from vector2.jobs._saga import step as _step

__all__ = [
    "BatchEnd", "BatchFailure", "BatchProgress", "BoundJob", "BoundStep", "Job", "Marker", "Step", "StepMarker",
    "batch_progress", "cancel_batch", "job", "job_id", "saga", "step",
]

# The engine calls this at every start, when the modules are open.
_loop.on_open.append(prepare)


class BoundJob[**P](Protocol):
    """A job method of one object, as `self.send_receipt` is."""

    def __call__(self, *args: P.args, **kwargs: P.kwargs) -> Coroutine[Any, Any, None]:
        """Runs the method at once, here."""

    def later(self, *args: P.args, **kwargs: P.kwargs) -> Coroutine[Any, Any, str]:
        """Stores a job with these arguments and gives its id. A method that also
        takes a `Caller` or an injected value: pass the others by name, and leave
        those out (the editor still asks for them)."""

    def options(self, *, after: str | float | None = None, key: str | None = None) -> "BoundJob[P]":
        """For the next `later`. `after`: not before this delay, such as "10m".
        `key`: while a job with this key waits, give its id and add none."""

    def batch(
        self, items: Iterable[tuple[Any, ...]], *, then: "BoundJob[[BatchEnd]] | None" = None,
        key: str | None = None,
    ) -> Coroutine[Any, Any, str]:
        """Stores one job for each tuple of arguments, at most 10000, and gives
        the id of the batch. `then` runs once when all have ended. `key`: while a
        batch with this key runs, give its id and add none."""


class Job[S, **P](Protocol):
    @overload
    def __get__(self, instance: None, owner: type) -> "Job[S, P]": ...
    @overload
    def __get__(self, instance: S, owner: type) -> BoundJob[P]: ...


class Marker(Protocol):
    def __call__[S, **P](self, fn: Callable[Concatenate[S, P], Awaitable[None]], /) -> Job[S, P]: ...


class BoundStep[**P, R](Protocol):
    """A step of one object, as `self.checkout.reserve` is."""

    def __call__(self, *args: P.args, **kwargs: P.kwargs) -> Coroutine[Any, Any, R]:
        """Runs the method at once, here."""

    def start(self, *args: P.args, **kwargs: P.kwargs) -> Coroutine[Any, Any, str]:
        """Starts the saga with these arguments and gives its id. Only the first
        step can start it."""

    def options(self, *, key: str | None = None) -> "BoundStep[P, R]":
        """For the next `start`. While a saga with this key runs, give its id and
        start none."""


class Step[S, **P, R](Protocol):
    @overload
    def __get__(self, instance: None, owner: type) -> "Step[S, P, R]": ...
    @overload
    def __get__(self, instance: S, owner: type) -> BoundStep[P, R]: ...


class StepMarker(Protocol):
    def __call__[S, **P, R](self, fn: Callable[Concatenate[S, P], Awaitable[R]], /) -> Step[S, P, R]: ...


def step(
    *, undo: str | None, retries: int = 3, deadline: str | float = "30s", concurrency: int = 1,
    priority: int = 0, allow: str | None = None, undo_retries: int = 10,
) -> StepMarker:
    """Marks an `async def` method as a step of a `@saga` class. `undo`: the method
    that takes it back, or None when it cannot be undone; it must be written.
    `undo_retries`: the tries of the undo after the first one. The others are as
    for `@job`."""
    return _step(
        undo=undo, retries=retries, deadline=deadline, concurrency=concurrency, priority=priority,
        allow=allow, undo_retries=undo_retries,
    )


@overload
def job[S, **P](fn: Callable[Concatenate[S, P], Awaitable[None]], /) -> Job[S, P]: ...
@overload
def job(
    *, retries: int = 3, deadline: str | float = "30s", concurrency: int = 1, priority: int = 0,
    every: str | float | None = None, cron: str | None = None, timezone: str = "UTC", allow: str | None = None,
    aliases: tuple[str, ...] = (), misfire: Literal["skip", "run_once", "catch_up"] = "run_once",
    overlap: Literal["allow", "skip", "queue"] = "skip", grace: str | float = "60s", max_catch_up: int = 10,
) -> Marker: ...
def job(fn=None, /, **options):
    """Marks an `async def` method as a job.

    `retries` (0 to 20): tries after the first one. `deadline`: the longest one try
    may take. `concurrency` (1 to 64): runs at the same time over all workers.
    `priority` (-100 to 100): higher runs first. `allow`: the permission that the
    caller needs to ask for it. `aliases`: old names, such as "Orders.mail", so
    jobs that wait under them still run.

    A schedule: `every="5m"`, or `cron="0 2 * * *"` with `timezone`. A time that
    summer time skips does not run; one that comes twice runs twice. `misfire`
    says what happens to times that were missed: "skip" runs the last one only
    within `grace`, "run_once" runs the last one, "catch_up" the last
    `max_catch_up`. `overlap` says what happens while a run waits or runs: "skip"
    adds none, "queue" lets one more wait, "allow" adds it."""
    return mark(options) if fn is None else mark(options)(fn)
