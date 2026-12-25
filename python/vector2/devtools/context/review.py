"""`check_code`: every rule that the code breaks, with the file, the line and what to do."""

import warnings
from dataclasses import dataclass
from pathlib import Path

from vector2.devtools.guard import live as guard_live, store as guard_store, task as guard_task
from vector2.devtools.mcp import project as mcp_project
from vector2.devtools.context import scope
from vector2.core.errors import CliError

MOST = 100


@dataclass(frozen=True, slots=True)
class Violation:
    rule: str
    # Empty and 0: the project as a whole.
    file: str
    line: int
    fix: str


@dataclass(frozen=True, slots=True)
class Review:
    # "accepted" or "rejected".
    status: str
    violations: list[Violation]
    # Worth a look. They do not reject the code.
    warnings: list[Violation]
    more: int = 0


def review(root: Path) -> Review:
    """Checks the project as it is now. It runs no code of the project."""
    found = [*_live(root), *_scope(root), *_scan(root)]
    placed = {one.rule for one in found}
    found += [Violation(code, "", 0, guard_task.MESSAGES[code]) for code in guard_task.check_task(root)
              if code not in placed]
    found.sort(key=lambda one: (one.file, one.line, one.rule))
    return Review("rejected" if found else "accepted", found[:MOST], _warnings(root), max(0, len(found) - MOST))


def outside_task(paths: list[str]) -> list[Violation]:
    return [Violation(scope.CODE, path, 0, "This file is not part of the task. Undo the change, or ask the operator to "
                      "widen the task.") for path in paths]


def _live(root: Path) -> list[Violation]:
    with warnings.catch_warnings():
        warnings.simplefilter("ignore", SyntaxWarning)
        broken = guard_live.find_live(root, guard_store.rules(root))
    return [Violation(one.code, one.file, one.line, guard_live.MESSAGES[one.code]) for one in broken]


def _scope(root: Path) -> list[Violation]:
    try:
        return outside_task(scope.changed_outside(root))
    except (OSError, ValueError):
        return [Violation(scope.CODE, "", 0, "The task file is damaged. The operator can end the task.")]


def _scan(root: Path) -> list[Violation]:
    """The security scan. Its rules have the numbers of the Guard's task stage."""
    return [Violation(code, file, line, guard_task.MESSAGES[code]) for file, line, code in
            ((file, line, f"G2{code[-2:]}") for file, line, code in mcp_project.scan_places(root))]


def _warnings(root: Path) -> list[Violation]:
    from vector2.devtools.checks.structure import warnings_of

    try:
        return [Violation("structure", one.file, one.line, one.message) for one in warnings_of(root)][:MOST]
    except (CliError, OSError):
        return []
