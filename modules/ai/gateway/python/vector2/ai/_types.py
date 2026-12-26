"""The typed values of the AI gateway. Plain dataclasses; the engine passes them as lists of their fields, in order."""

from dataclasses import dataclass
from typing import Literal

from vector2.ai._schema import schema_text

__all__ = ["Call", "Message", "Result", "Tool", "Usage", "Answer"]


@dataclass(frozen=True, slots=True)
class Message:
    """One message of the conversation. `cache` asks the provider to cache it and everything before it, where it supports that."""

    role: Literal["system", "user", "assistant"]
    text: str
    cache: bool = False


@dataclass(frozen=True, slots=True)
class Tool:
    """A tool the model may call. `schema` is JSON Schema text of an object, or use `Tool.typed`."""

    name: str
    about: str
    schema: str

    @classmethod
    def typed(cls, name: str, about: str, arguments: type) -> "Tool":
        """A tool whose arguments are the fields of a dataclass."""
        return cls(name, about, schema_text(arguments))


@dataclass(frozen=True, slots=True)
class Call:
    """A tool call the model proposed. `arguments` is JSON text; nothing runs on the model's word."""

    id: str
    name: str
    arguments: str


@dataclass(frozen=True, slots=True)
class Result:
    """The result of one tool call, to send back to the model with the calls it answers."""

    id: str
    name: str
    text: str


@dataclass(frozen=True, slots=True)
class Usage:
    """Tokens the provider counted: all input, output, and the part of the input that came from its cache."""

    input: int
    output: int
    cached: int


@dataclass(frozen=True, slots=True)
class Answer:
    """A whole answer: its text, the calls it proposed, its usage, and why it stopped."""

    text: str
    calls: list[Call]
    usage: Usage
    stop: str
