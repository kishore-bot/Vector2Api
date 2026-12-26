"""`who_uses`: what breaks when a declaration changes."""

from collections import deque
from dataclasses import dataclass

from vector2.devtools.context.find import Found, shown
from vector2.devtools.context.index import CodeIndex, Use

MOST_USES = 50


@dataclass(frozen=True, slots=True)
class UsedAt:
    user: str
    file: str
    lines: list[int]


@dataclass(frozen=True, slots=True)
class Impact:
    declared: Found
    direct: list[UsedAt]
    # The same last name on a value whose class is not known. Look at these by hand.
    possible: list[UsedAt]
    # Reached in one step or more.
    routes: list[str]
    jobs: list[str]
    tests: list[str]
    advice: str
    # False: some files could not be read, so "nobody" is not certain.
    complete: bool
    more: int = 0


@dataclass(frozen=True, slots=True)
class Unclear:
    """The name fits several declarations, or none."""

    candidates: list[str]
    advice: str


def who_uses(index: CodeIndex, name: str) -> Impact | Unclear:
    """Everything that depends on `name`, such as `Orders.refund` or `features.orders.models.Order`."""
    fits = [one for one in index.symbols if f".{one}".endswith(f".{name}")]
    if len(fits) != 1:
        return Unclear(sorted(fits)[:MOST_USES], "Ask again with one of these full names." if fits else
                       "There is no such declaration. Look for it with find_code.")
    (target,) = fits
    users: dict[str, list[Use]] = {}
    for use in index.uses:
        if use.exact:
            users.setdefault(use.target, []).append(use)
    direct = [use for use in index.uses if use.exact and _within(use.target, target) and not _within(use.user, target)]
    possible = [use for use in index.uses if not use.exact and use.target == target]
    reached = _reached(index, users, target)
    kinds: dict[str, list[str]] = {"route": [], "job": [], "test": []}
    for one in sorted(reached):
        if (symbol := index.symbols.get(one)) is not None:
            for kind in _roles(index, one, symbol.kind, symbol.file):
                kinds[kind].append(one)
    callers = _at(direct)
    return Impact(shown(index.symbols[target]), callers[:MOST_USES], _at(possible)[:MOST_USES], kinds["route"][:MOST_USES],
                  kinds["job"][:MOST_USES], kinds["test"][:MOST_USES], _advice(index, direct, possible, kinds["test"]),
                  not index.unread, max(0, len(callers) - MOST_USES))


def _within(name: str, owner: str) -> bool:
    return f"{name}.".startswith(f"{owner}.")


def _reached(index: CodeIndex, users: dict[str, list[Use]], target: str) -> set[str]:
    """`target`, its members, and everything that uses them, however many steps away."""
    waiting = deque(name for name in index.symbols if _within(name, target))
    seen = set(waiting)
    while waiting:
        for use in users.get(waiting.popleft(), ()):
            if use.user not in seen:
                seen.add(use.user)
                waiting.append(use.user)
    return seen


def _roles(index: CodeIndex, name: str, kind: str, file: str) -> list[str]:
    if kind in ("route", "job", "test"):
        return [kind]
    # A method of a test class, or a fixture of a test file.
    return ["test"] if file.startswith("tests/") and kind in ("method", "function") else []


def _at(uses: list[Use]) -> list[UsedAt]:
    """One entry for each user, with all its lines."""
    lines: dict[tuple[str, str], set[int]] = {}
    for use in uses:
        lines.setdefault((use.user, use.file), set()).add(use.line)
    return [UsedAt(user, file, sorted(found)) for (user, file), found in lines.items()]


def _advice(index: CodeIndex, direct: list[Use], possible: list[Use], tests: list[str]) -> str:
    if index.unread:
        return f"{index.unread} files could not be read. Search them by hand before you change or remove this."
    if not direct and not possible:
        return "No code uses it. A client outside this project may still call a route or read a table."
    return ("Change every place in `direct`, and look at `possible` by hand. "
            + ("Run the tests listed here." if tests else "No test reaches it, so write one first."))
