"""Answers from your own documents, with sources: the module `rag`.

    @unit
    class Manuals:
        rag_docs: Rag

        @command
        async def upload(self, name: str, text: str, version: int) -> str:
            return (await self.rag_docs.put(name, text, source="manuals", version=version)).state

        @rag("manuals", instruct="Answer briefly, only from the manuals.")
        async def ask(self, question: str) -> Answer:
            \"\"\"Answers a question about our products.\"\"\"

Declarations only. Cutting, vectors, search, quoting and the model call are all in
Rust, and every call works on the documents of the caller's tenant.
"""

from collections.abc import Sequence
from datetime import date
from typing import Literal

from vector2 import _engine, _loop
from vector2.rag._marks import cag, rag
from vector2.rag._types import Answer, Context, Passage, Put, Question, Source, SourceText, Usage

__all__ = ["Answer", "Context", "Passage", "Put", "Question", "Rag", "Source", "SourceText", "Usage", "cag", "rag"]


def _source(cell: list) -> Source:
    """The cell of a citation: `[document, index, source, version, dated]`."""
    document, index, source, version, dated = cell
    return Source(document, index, source, version, date.fromisoformat(dated))


def _sources(cells: list) -> tuple[Source, ...]:
    return tuple(_source(cell) for cell in cells)


def _day(value: date | None) -> str | None:
    return None if value is None else value.isoformat()


def _names(value: Sequence[str] | None) -> list[str] | None:
    return None if value is None else list(value)


async def _ask(service: str, *args: object) -> object:
    return await _engine.module_ask(service, (_loop.asker.get(), *args), None, "")


class Rag:
    """The documents of the caller's tenant, injected by the app as a typed attribute or parameter."""

    async def put(self, document: str, text: str, *, source: str, version: int, dated: date | None = None) -> Put:
        """Stores a document, cut into chunks. It replaces the stored one only with a higher `version`;
        the same content costs nothing. A large text is stored by a job when the app uses `jobs`."""
        state, job, chunks = await _ask("rag.put/1", document, text, source, version, _day(dated))
        return Put(state, job, chunks)

    async def remove(self, document: str) -> bool:
        """Removes a document and its queued versions. Returns whether there was one."""
        return await _ask("rag.remove/1", document)

    async def search(self, question: str, *, top_k: int = 5, sources: Sequence[str] | None = None,
                     since: date | None = None, until: date | None = None,
                     by: Literal["both", "meaning", "words"] = "both") -> list[Passage]:
        """The chunks that fit best, the best first: by meaning and by words together, or by
        one of them. By words no embedding model is asked, and a passage has no score."""
        found = await _ask("rag.search/1", question, top_k, _names(sources), _day(since), _day(until), by)
        return [Passage(text, score, _source(cell), how) for text, score, cell, how in found]

    async def context(self, question: str, *, budget: int | None = None, min_score: float = 0.2, top_k: int = 20,
                      sources: Sequence[str] | None = None, since: date | None = None,
                      until: date | None = None) -> Context:
        """The chunks that fit best, by meaning and by words, as quoted data of at most
        `budget` bytes, by default what `[rag] max_input` leaves. A chunk under `min_score` is
        left out, unless it holds a code or number of the question or most of its rare words."""
        text, cells, size = await _ask("rag.context/1", question, budget, float(min_score), top_k,
                                       _names(sources), _day(since), _day(until))
        return Context(text, _sources(cells), size)

    async def text(self, source: str, *, limit: int | None = None) -> SourceText:
        """The whole source, for a cached answer. It is refused when it is over `limit` bytes."""
        text, cells, digest = await _ask("rag.text/1", source, limit)
        return SourceText(text, _sources(cells), digest)
