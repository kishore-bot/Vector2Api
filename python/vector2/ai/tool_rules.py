"""Bounded argument policies for model-planned calls."""

import re
from dataclasses import dataclass, field

from vector2.core.errors import StartupError

_MAX_VALUE = 4096
_MAX_PATTERN = 256
_MAX_FIELDS = 16
_NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_]{0,63}")
# One fixed-width atom, optionally repeated. Exclude groups, alternation, counted repeats,
# lookaround and backreferences. With only one repeated atom, matching has linear cost.
_ATOM = re.compile(r"(?:\\[dDsSwW.\\^$*+?{}\[\]|()\-]|\[(?:\\[^\n]|[^\\\[\]\n])+\]|[^\\^$*+?{}\[\]|()\n])([*+?]?)")


@dataclass(frozen=True, slots=True, init=False)
class Only:
    """Let a declared tool run without exception approval when all named arguments match."""

    tool: str
    _fields: tuple[tuple[tuple[str, ...], re.Pattern[str]], ...] = field(repr=False)

    def __init__(self, tool: str, /, **rules: str):
        if type(tool) is not str or not 0 < len(tool) <= 64:
            raise StartupError("Only needs a declared tool name.")
        if not 1 <= len(rules) <= _MAX_FIELDS:
            raise StartupError("Only needs 1 to 16 named argument rules.")
        fields = []
        for name, pattern in sorted(rules.items()):
            path = tuple(name.split(".", maxsplit=8))
            if len(path) > 8 or not all(_NAME.fullmatch(part) for part in path):
                raise StartupError("Use a named argument or a dotted object path in Only.")
            fields.append((path, _pattern(pattern)))
        object.__setattr__(self, "tool", tool)
        object.__setattr__(self, "_fields", tuple(fields))

    def _matches(self, arguments: dict) -> bool:
        for path, pattern in self._fields:
            value = arguments
            for part in path:
                value = value.get(part) if type(value) is dict else None
            if type(value) is not str or len(value) > _MAX_VALUE or pattern.fullmatch(value) is None:
                return False
        return True

    def _definition(self) -> tuple:
        return self.tool, tuple((path, pattern.pattern) for path, pattern in self._fields)


def _pattern(pattern: str) -> re.Pattern[str]:
    error = "Use 1 to 256 characters of literals, dots, or character classes in Only, with at most one *, +, or ?."
    if type(pattern) is not str or not 1 <= len(pattern) <= _MAX_PATTERN:
        raise StartupError(error)
    offset = repeats = 0
    while offset < len(pattern):
        atom = _ATOM.match(pattern, offset)
        if atom is None:
            raise StartupError(error)
        repeats += bool(atom[1])
        offset = atom.end()
    if repeats > 1:
        raise StartupError(error)
    try:
        return re.compile(pattern)
    except re.PatternError:
        raise StartupError("Fix the invalid character class in an Only rule.") from None


def checked_rules(rules, tools) -> dict[str, Only]:
    """Check a rule declaration and index its constraints by tool name."""
    if not isinstance(rules, (list, tuple)) or len(rules) > len(tools):
        raise StartupError("Pass at most one Only rule per declared tool in rules=.")
    checked = {}
    for rule in rules:
        if type(rule) is not Only or rule.tool not in tools or rule.tool in checked:
            raise StartupError("Each Only rule in rules= needs a distinct name from tools=.")
        checked[rule.tool] = rule
    return checked
