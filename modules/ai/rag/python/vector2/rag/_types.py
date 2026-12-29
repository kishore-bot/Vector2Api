"""The typed values of the module `rag`."""

from dataclasses import dataclass
from datetime import date
from typing import Annotated, Literal

from vector2 import MaxLen

__all__ = ["Answer", "Context", "Passage", "Put", "Question", "Source", "SourceText", "Usage"]


@dataclass(frozen=True, slots=True)
class Source:
    """One chunk of one version of a document; `index` counts from 0."""

    document: str
    index: int
    source: str
    version: int
    dated: date


@dataclass(frozen=True, slots=True)
class Passage:
    """A chunk that a search found. `score` is the cosine similarity, 1 is closest; a search
    by words alone asks no model and has none."""

    text: str
    score: float | None
    source: Source
    found_by: Literal["meaning", "words", "both"]


@dataclass(frozen=True, slots=True)
class Put:
    """What a `put` did. `job` is the id of the job that will store a large document."""

    state: Literal["stored", "unchanged", "queued"]
    job: str | None
    chunks: int


@dataclass(frozen=True, slots=True)
class Context:
    """Quoted data for your own model call, with its sources in the order of relevance."""

    quoted_text: str
    sources: tuple[Source, ...]
    bytes: int


@dataclass(frozen=True, slots=True)
class SourceText:
    """Every chunk of one source, quoted as data. `digest` changes with every new version."""

    quoted_text: str
    sources: tuple[Source, ...]
    digest: str


@dataclass(frozen=True, slots=True)
class Usage:
    """Tokens that the provider counted. Zero when no model was called."""

    input: int
    output: int
    cached: int


@dataclass(frozen=True, slots=True)
class Answer:
    """A model answer and the chunks that it cites. `found` is False when the documents had nothing."""

    text: str
    sources: tuple[Source, ...]
    found: bool
    usage: Usage


@dataclass(frozen=True, slots=True)
class Question:
    """The request body of a `@rag` or `@cag` route."""

    question: Annotated[str, MaxLen(2048)]
