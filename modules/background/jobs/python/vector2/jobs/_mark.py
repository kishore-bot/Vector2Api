"""The mark that `@job` leaves. The module checks the values when the app starts."""

from collections.abc import Callable
from dataclasses import dataclass

from vector2.declare import starts_alone


@dataclass(frozen=True, slots=True)
class JobOptions:
    retries: int = 3
    deadline: str | float = "30s"
    concurrency: int = 1
    priority: int = 0
    every: str | float | None = None
    cron: str | None = None
    timezone: str = "UTC"
    allow: str | None = None
    aliases: tuple[str, ...] = ()
    misfire: str = "run_once"
    overlap: str = "skip"
    grace: str | float = "60s"
    max_catch_up: int = 10
    # Set by `@saga`: "step" or "undo", the place of a step and the name of its
    # undo ("" when it cannot be undone). "" for a job of its own.
    part: str = ""
    step: int = 0
    undo: str = ""


def mark(options: dict) -> Callable:
    """`options` are the keyword arguments of `@job`; an unknown one raises here."""
    declared = JobOptions(**options)

    def leave(fn):
        fn.__vector_work__ = ("jobs", declared)
        # Without a schedule somebody asks for the job, and so for its class.
        timed = declared.every is not None or declared.cron is not None
        return starts_alone("@job with a schedule", fn) if timed else fn

    return leave
