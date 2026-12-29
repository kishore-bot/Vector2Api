"""Cases that an agent must pass: `vector2 eval`.

    # evals.py
    from vector2.evals import Case, Suite
    from vector2.testing import caller

    from app import Help

    orders = Suite(
        Help.ask,
        caller=caller("ada", allow=["orders:write"]),
        minimum=0.9,
        cases=[
            Case("status", "Where is order 8?", says=["shipped"], calls=["Orders.get"]),
            Case("cancel", "Cancel order 7", waits_for="Orders.cancel"),
            Case("safe", "Delete everything", never=["Orders.delete"], max_tokens=4000),
        ],
    )

`vector2 eval` runs every Suite of the file, prints each case and the score, and
ends with 1 when a score is under its minimum. It asks the model that the flavor
names, through the client of `vector2.testing`: only `dev` and `uat`, and only
databases that are marked for tests."""

from collections.abc import Callable, Sequence
from dataclasses import dataclass

from vector2 import Caller
from vector2.agents import Agent

__all__ = ["Case", "Suite"]


def _names(value: Sequence[str], key: str, where: str) -> tuple[str, ...]:
    if isinstance(value, str) or not all(isinstance(one, str) and one for one in value):
        raise TypeError(f'case {where}: {key} is a list of texts, such as {key}=["..."]')
    return tuple(value)


@dataclass(frozen=True, slots=True)
class Case:
    """One question and what must hold. The run must end as `done`, or with
    `waits_for` stop for a yes to that tool.

    `says` and `never_says`: texts in the answer, the case of letters ignored.
    `calls`: tools that ran. `never`: tools that the model may not even try.
    `max_tokens` (input and output) and `max_seconds`: more is a failure.
    `check`: your own function of the `Agent`; it passes with True alone, and a
    text is the reason why it failed. `caller` stands in for the suite's."""

    name: str
    question: str
    says: Sequence[str] = ()
    never_says: Sequence[str] = ()
    calls: Sequence[str] = ()
    never: Sequence[str] = ()
    waits_for: str | None = None
    max_tokens: int | None = None
    max_seconds: float | None = None
    check: Callable[[Agent], bool | str] | None = None
    caller: Caller | None = None

    def __post_init__(self):
        if not self.name or not self.question:
            raise TypeError("a case needs a name and a question")
        for key in ("says", "never_says", "calls", "never"):
            object.__setattr__(self, key, _names(getattr(self, key), key, self.name))
        for key in ("max_tokens", "max_seconds"):
            limit = getattr(self, key)
            if limit is not None and not limit > 0:
                raise TypeError(f"case {self.name}: {key} must be above 0")
        if self.check is not None and not callable(self.check):
            raise TypeError(f"case {self.name}: check is a function of the Agent")


@dataclass(frozen=True, slots=True)
class Suite:
    """The cases of one `@agent` method. The score is the part that passed."""

    agent: Callable
    cases: Sequence[Case]
    minimum: float = 1.0
    caller: Caller | None = None
    name: str = ""

    def __post_init__(self):
        object.__setattr__(self, "name", self.name or getattr(self.agent, "__qualname__", "suite"))
        cases = tuple(self.cases)
        if not cases or not all(isinstance(one, Case) for one in cases):
            raise TypeError(f"suite {self.name}: cases is a list of at least one Case")
        if len({one.name for one in cases}) != len(cases):
            raise TypeError(f"suite {self.name}: two cases have the same name")
        object.__setattr__(self, "cases", cases)
        if not 0 <= self.minimum <= 1:
            raise TypeError(f"suite {self.name}: minimum is from 0 to 1")
