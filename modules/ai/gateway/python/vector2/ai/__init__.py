"""Model calls through the module `ai`: one whole answer, a stream of text, or embeddings.

Declarations only. Quota, prices, limits, redaction, retries and the provider's own
API are all in Rust (the module `ai`). Keys live in the vault, never here.

    answer = await ai.ask("", [Message("user", "Hello")])
    async for piece in ai.stream("", [Message("user", "Tell me a story")]):
        print(piece, end="")
    vectors = await ai.embed("", ["first text", "second text"])

`profile` is "" for `[ai]` in vector.toml, else the name of `[ai.NAME]`. The caller is
read from the request at each call; a stream belongs to the request that opened it.
"""

from array import array
from collections.abc import Sequence
from typing import TypeVar

from vector2 import Flow, _engine, _loop
from vector2.ai._schema import decode, schema_text
from vector2.ai._types import Answer, Call, Calls, Message, Result, Results, Tool, Usage

__all__ = ["AI", "Answer", "Call", "Calls", "Message", "Result", "Results", "Tool", "Usage"]

T = TypeVar("T")

type Said = Message | Calls | Results
"""One entry of a conversation."""


def _cells(messages: Sequence[Said]) -> list:
    """The conversation as the module reads it, in its order."""
    cells: list = []
    for said in messages:
        match said:
            case Calls():
                cells.append(("calls", list(said.calls)))
            case Results():
                cells.append(("results", list(said.results)))
            case _:
                cells.append(said)
    return cells


def _options(max_output: int | None, temperature: float | None, tools: Sequence[Tool],
             schema: str | None) -> list[tuple]:
    options: list[tuple] = []
    if max_output is not None:
        options.append(("max_output", int(max_output)))
    if temperature is not None:
        options.append(("temperature", float(temperature)))
    if tools:
        options.append(("tools", list(tools)))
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

    async def ask(self, profile: str, messages: Sequence[Said], *,
                  tools: Sequence[Tool] = (),
                  max_output: int | None = None, temperature: float | None = None,
                  answer: type[T] | None = None) -> Answer | T:
        """One whole answer. With `answer` (a dataclass), the model is asked for JSON of that shape, and the result is that dataclass.

        After the answer proposed calls, go on with the same list and `Calls(reply.calls)`, `Results([...])`
        and any later messages after it."""
        schema = None if answer is None else schema_text(answer)
        args = (_loop.asker.get(), profile or self._entry, _cells(messages),
                _options(max_output, temperature, tools, schema))
        raw = await _engine.module_ask("ai.chat/1", args, None, "")
        reply = _answer(raw)
        if answer is None:
            return reply
        return decode(answer, reply.text)

    def stream(self, profile: str, messages: Sequence[Said], *,
               tools: Sequence[Tool] = (),
               max_output: int | None = None, temperature: float | None = None) -> Flow[str]:
        """The text as it arrives, in pieces. Tool calls and usage come with `ask`, not here.

        Loop over it with `async for`, or return it from a `@stream`: then no Python runs
        for each piece. A refusal is raised at the first read. Leaving the loop closes the
        stream."""
        args = (_loop.asker.get(), profile or self._entry, _cells(messages),
                _options(max_output, temperature, tools, None))
        return _engine.module_flow("ai.stream/1", args, "")

    async def embed(self, profile: str, texts: Sequence[str]) -> list[list[float]]:
        """One vector for each text, in order. Vectors are lists of floats."""
        args = (_loop.asker.get(), profile or self._entry, list(texts))
        raw = await _engine.module_ask("ai.embed/1", args, None, "")
        return [array("f", bytes(item)).tolist() for item in raw]
