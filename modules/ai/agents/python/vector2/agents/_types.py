"""The typed values of the module `agents`."""

from dataclasses import dataclass
from datetime import datetime
from typing import Literal

__all__ = ["Agent", "AgentQuestion", "Memory", "Note", "State", "Step", "Usage", "Waiting"]

State = Literal["running", "waiting", "approved", "declined", "done", "stopped", "failed"]


@dataclass(frozen=True, slots=True)
class Step:
    """One tool call. `status` says what became of it."""

    tool: str
    status: Literal["done", "refused", "failed", "declined", "uncertain"]


@dataclass(frozen=True, slots=True)
class Usage:
    """Tokens that the provider counted, and how often the model was asked."""

    input: int
    output: int
    calls: int


@dataclass(frozen=True, slots=True)
class Waiting:
    """The call that waits for a yes. `approval` stands for this tool with these arguments only."""

    approval: str
    tool: str
    arguments: str


@dataclass(frozen=True, slots=True)
class Agent:
    """What one run of an agent has come to. `run` is its id, to approve, stop or go on."""

    run: str
    agent: str
    state: State
    text: str
    steps: tuple[Step, ...]
    usage: Usage
    waiting: Waiting | None


@dataclass(frozen=True, slots=True)
class Memory:
    """`@agent(..., memory=Memory())`: a run is given `recall` notes (1 to 50) of its
    user, as data: the newest, or with `by="meaning"` those closest to the question and
    a few of the newest. That needs `embedding_model` in the `[ai]` profile."""

    recall: int = 20
    by: Literal["newest", "meaning"] = "newest"


@dataclass(frozen=True, slots=True)
class Note:
    """One note that is kept about a user."""

    id: str
    text: str
    created: datetime
    expires: datetime


@dataclass(frozen=True, slots=True)
class AgentQuestion:
    """The request body of an `@agent` route."""

    # 1 to 16384 bytes, checked in Rust (`decide.rs`), the one place that says it.
    question: str
