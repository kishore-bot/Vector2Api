"""Loads the app and the cases, runs them through the test client, and scores."""

import importlib
import pathlib
import sys
import time
from dataclasses import dataclass

from vector2 import App
from vector2.agents._types import AgentQuestion
from vector2.evals import Suite
from vector2.evals._judge import judge
from vector2.testing import Client


@dataclass(frozen=True, slots=True)
class Score:
    suite: str
    minimum: float
    # `(name of the case, reasons)`; no reason: passed.
    cases: tuple[tuple[str, tuple[str, ...]], ...]

    @property
    def passed(self) -> int:
        return sum(not reasons for _, reasons in self.cases)

    @property
    def score(self) -> float:
        return self.passed / len(self.cases)

    @property
    def ok(self) -> bool:
        return self.score >= self.minimum


class Setup(Exception):
    """The run could not start. The message says what to change."""


def load(target: str):
    """The module of `file.py`, `folder/file.py` or `package.module`."""
    source = pathlib.Path(target)
    if target.endswith(".py"):
        if not source.is_file():
            raise Setup(f"{target} is not a file")
        sys.path.insert(0, str(source.resolve().parent))
        return importlib.import_module(source.stem)
    return importlib.import_module(target)


def app_of(target: str) -> App:
    """`app.py` or `main:name`; without a name the one App of the module."""
    source, _, name = target.partition(":")
    module = load(source)
    if name:
        found = [getattr(module, name, None)]
    else:
        found = list({id(one): one for one in vars(module).values() if isinstance(one, App)}.values())
    if len(found) != 1 or not isinstance(found[0], App):
        raise Setup(f"{target} names no single App. Write --app file.py:name")
    return found[0]


def suites_of(file: str) -> list[Suite]:
    found = [one for one in vars(load(file)).values() if isinstance(one, Suite)]
    if not found:
        raise Setup(f"{file} has no Suite. Write one: orders = Suite(Help.ask, cases=[Case(...)])")
    return found


async def _case(client: Client, suite: Suite, case) -> tuple[str, ...]:
    started = time.monotonic()
    try:
        done = await client.call(suite.agent, AgentQuestion(case.question), caller=case.caller or suite.caller)
    except Exception as error:
        return (f"the run raised {type(error).__name__}: {error}",)
    return tuple(judge(case, done, time.monotonic() - started))


async def run(app: App, suites: list[Suite]) -> list[Score]:
    """One after the other, on one database that starts empty."""
    client = Client(app)
    # An eval measures the real model, so what the app sends is not held back.
    client._live = True
    async with client:
        return [
            Score(suite.name, suite.minimum, tuple([(case.name, await _case(client, suite, case))
                                                    for case in suite.cases]))
            for suite in suites
        ]
