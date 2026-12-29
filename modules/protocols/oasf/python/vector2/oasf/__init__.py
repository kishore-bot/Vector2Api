"""Typed declarations for an experimental OASF 1.2.0 record."""

from dataclasses import dataclass
from datetime import datetime

from vector2 import _engine, _loop

__all__ = ["Agent", "Record", "Skill", "record"]


@dataclass(frozen=True, slots=True)
class Skill:
    id: int
    name: str
    permission: str


@dataclass(frozen=True, slots=True)
class Agent:
    name: str
    version: str
    description: str
    url: str
    created_at: datetime
    authors: tuple[str, ...]
    skills: tuple[Skill, ...] = ()


@dataclass(frozen=True, slots=True)
class Record:
    """A validated OASF record encoded as JSON text."""

    wire: str


def record(agent: Agent) -> Record:
    """Export a record scoped to the current verified caller."""
    args = (
        _loop.asker.get(), agent.name, agent.version, agent.description, agent.url,
        agent.created_at.isoformat(), agent.authors, agent.skills,
    )
    return Record(_engine.module_call("oasf.record/1", args))
