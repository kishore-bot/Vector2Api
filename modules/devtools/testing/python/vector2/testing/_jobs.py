"""The jobs of a test: what was put in, and how a run of the due ones ended."""

import annotationlib
import dataclasses
import inspect
from datetime import datetime
from typing import get_type_hints

from vector2.testing._typed import built


@dataclasses.dataclass(frozen=True, slots=True)
class SentJob:
    """One job. `name` is "Class.method", `due` the time from which it may run,
    `input` its arguments as the queue stores them, `state` one of waiting,
    ready, running, done and dead."""

    id: str
    name: str
    tenant: str
    user: str
    due: datetime
    input: object
    state: str

    def argument(self, method, name: str):
        """The argument `name` as the parameter of the job `method` says it is,
        such as its dataclass."""
        function = getattr(method, "__func__", method)
        if name not in inspect.signature(function, annotation_format=annotationlib.Format.STRING).parameters:
            raise TypeError(f"{function.__qualname__} has no parameter {name}")
        hint = get_type_hints(function, include_extras=True)[name]
        return built(hint, self.input[name])


@dataclasses.dataclass(frozen=True, slots=True)
class JobRun:
    """How one job ended: "done", "retry" (it waits for its next try), "dead" or
    "lost" (its lease was lost)."""

    name: str
    id: str
    outcome: str
    error: str


class JobFailed(AssertionError):
    """A job of `run_jobs` did not end well. `runs` has all that ran."""

    def __init__(self, runs: list[JobRun]):
        failed = (f"{one.name} {one.id}: {one.outcome}, {one.error}" for one in runs if one.outcome != "done")
        super().__init__("; ".join(failed))
        self.runs = runs
