"""Model calls through the module `ai`: one whole answer, a stream of text, or embeddings.

Declarations only. Quota, prices, limits, redaction, retries and the provider's own
API are all in Rust (the module `ai`). Keys live in the vault, never here.

    answer = await ai.ask("", [Message("user", "Hello")])
    async for piece in ai.stream("", [Message("user", "Tell me a story")]):
        print(piece, end="")
    vectors = await ai.embed("", ["first text", "second text"])

`profile` is "" for `[ai]` in vector.toml, else the name of `[ai.NAME]`. The caller is
read from the request at each call, so a stream read later still checks the owner.
"""

import asyncio
from array import array
from collections.abc import AsyncIterator, Sequence
from typing import TypeVar

from vector2 import _engine, _loop
from vector2.ai._schema import decode, schema_text
from vector2.ai._types import Answer, Call, Message, Result, Tool, Usage

__all__ = ["AI", "Answer", "Call", "Message", "Result", "Tool", "Usage"]

T = TypeVar("T")

# Closes of streams that were left before their end. Kept so they run to the end.
_closing: set[asyncio.Task] = set()


def _options(max_output: int | None, temperature: float | None, tools: Sequence[Tool],
             calls: Sequence[Call], results: Sequence[Result], schema: str | None) -> list[tuple]:
    options: list[tuple] = []
    if max_output is not None:
        options.append(("max_output", int(max_output)))
    if temperature is not None:
        options.append(("temperature", float(temperature)))
    if tools:
        options.append(("tools", list(tools)))
    if calls:
        options.append(("calls", list(calls)))
    if results:
        options.append(("results", list(results)))
    if schema is not None:
        options.append(("schema", schema))
    return options


def _answer(raw: list) -> Answer:
    """The untyped cell of `ai.chat/1`: `[text, calls, [input, output, cached], stop]`."""
    text, calls, usage, stop = raw
    return Answer(text, [Call(*call) for call in calls], Usage(*usage), stop)


class AI:
    """The model gateway, injected by the app as a typed parameter. Every method is async.

    `entry` is the profile that `profile=""` means: the entry that the engine made it for."""

    def __init__(self, entry: str = ""):
        self._entry = entry

    async def ask(self, profile: str, messages: Sequence[Message], *,
                  tools: Sequence[Tool] = (), calls: Sequence[Call] = (), results: Sequence[Result] = (),
                  max_output: int | None = None, temperature: float | None = None,
                  answer: type[T] | None = None) -> Answer | T:
        """One whole answer. With `answer` (a dataclass), the model is asked for JSON of that shape, and the result is that dataclass."""
        schema = None if answer is None else schema_text(answer)
        args = (_loop.asker.get(), profile or self._entry, list(messages),
                _options(max_output, temperature, tools, calls, results, schema))
        raw = await _engine.module_ask("ai.chat/1", args, None, "")
        reply = _answer(raw)
        if answer is None:
            return reply
        return decode(answer, reply.text)

    async def stream(self, profile: str, messages: Sequence[Message], *,
                     tools: Sequence[Tool] = (), calls: Sequence[Call] = (), results: Sequence[Result] = (),
                     max_output: int | None = None, temperature: float | None = None) -> AsyncIterator[str]:
        """The text as it arrives, in pieces. Tool calls and usage come with `ask`, not here.

        Leaving the loop early closes the stream at once."""
        args = (_loop.asker.get(), profile or self._entry, list(messages),
                _options(max_output, temperature, tools, calls, results, None))
        stream_id = await _engine.module_ask("ai.stream/1", args, int, "")
        finished = False
        try:
            while True:
                piece = await _engine.module_ask("ai.next/1", (_loop.asker.get(), stream_id, False), None, "")
                if isinstance(piece, str):
                    yield piece
                    continue
                finished = True
                return
        finally:
            if not finished:
                task = asyncio.ensure_future(_close(stream_id))
                _closing.add(task)
                task.add_done_callback(_closing.discard)

    async def embed(self, profile: str, texts: Sequence[str]) -> list[list[float]]:
        """One vector for each text, in order. Vectors are lists of floats."""
        args = (_loop.asker.get(), profile or self._entry, list(texts))
        raw = await _engine.module_ask("ai.embed/1", args, None, "")
        return [array("f", bytes(item)).tolist() for item in raw]


async def _close(stream_id: int) -> None:
    await _engine.module_ask("ai.next/1", (_loop.asker.get(), stream_id, True), None, "")
