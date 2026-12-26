"""The MCP tools that tell a coding agent what the project has: `find_code`,
`who_uses`, `decisions` and `check_code`. They read, and never write."""

from dataclasses import asdict, dataclass
from pathlib import Path

from vector2.devtools.context.decisions import Decision, read_decisions
from vector2.devtools.context.find import find
from vector2.devtools.context.index import Reader
from vector2.devtools.context.review import review
from vector2.devtools.context.uses import who_uses

NAMES = ("find_code", "who_uses", "decisions", "check_code")


@dataclass(frozen=True, slots=True)
class Known:
    decisions: list[Decision]
    # Files in docs/decisions that nobody can read. They count for nothing.
    broken: list[str]


class ContextTools:
    """The tools of one MCP session. The index stays in memory between two calls."""

    def __init__(self, root: Path) -> None:
        self._root = root
        self._reader = Reader(root)

    def call(self, name: str, arguments: dict) -> dict:
        """The answer as JSON. The Guard has checked the arguments."""
        return asdict(self._answer(name, arguments))

    def _answer(self, name: str, arguments: dict):
        if name == "check_code":
            return review(self._root)
        index = self._reader.read()
        if name == "who_uses":
            return who_uses(index, arguments["name"])
        decisions, broken = read_decisions(self._root, index)
        if name == "find_code":
            return find(index, decisions, arguments["task"])
        return Known(decisions, broken)
