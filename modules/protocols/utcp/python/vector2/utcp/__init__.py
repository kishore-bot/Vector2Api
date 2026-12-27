"""Typed declarations for experimental UTCP v1.1 manuals and HTTP tools."""

from dataclasses import dataclass
from typing import Literal

from vector2 import _engine, _loop

__all__ = ["Argument", "ExportTool", "Field", "Remote", "RemoteResult", "Tool", "ToolManual", "manual"]


@dataclass(frozen=True, slots=True)
class Tool:
    name: str
    untrusted_description: str
    untrusted_input_schema: str


@dataclass(frozen=True, slots=True)
class Argument:
    name: str
    value: str | int | float | bool | None


@dataclass(frozen=True, slots=True)
class RemoteResult:
    untrusted_json: bytes


class Remote:
    """The configured UTCP connection provided by the module."""

    async def tools(self) -> list[Tool]:
        found = await _engine.module_ask("utcp.tools/1", (_loop.asker.get(),), None, "")
        return [Tool(*row) for row in found]

    async def call(self, name: str, arguments: tuple[Argument, ...]) -> RemoteResult:
        """Call a configured remote tool and receive its untrusted JSON."""
        args = (_loop.asker.get(), name, arguments)
        return RemoteResult(await _engine.module_ask("utcp.call/1", args, None, ""))


@dataclass(frozen=True, slots=True)
class Field:
    name: str
    kind: Literal["string", "integer", "number", "boolean"]
    required: bool = False


@dataclass(frozen=True, slots=True)
class ExportTool:
    """An already implemented, caller-gated POST endpoint."""

    name: str
    description: str
    permission: str
    path: str
    fields: tuple[Field, ...] = ()


@dataclass(frozen=True, slots=True)
class ToolManual:
    wire: str


def manual(*, origin: str, tools: tuple[ExportTool, ...]) -> ToolManual:
    """Build a v1.1 manual of the declared tools visible to the verified caller."""
    args = (_loop.asker.get(), origin, tools)
    return ToolManual(_engine.module_call("utcp.manual/1", args))
