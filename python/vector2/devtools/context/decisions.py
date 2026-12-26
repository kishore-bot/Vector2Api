"""Decisions and lessons of a project: why the code is as it is.

Each one is a small file, `docs/decisions/0003-refunds-are-jobs.md`, with a TOML
head between two `+++` lines and the reason below. It names the code it is
about. When that code changes, the decision is `stale` until somebody confirms
it, so old knowledge never looks like a rule.
"""

import re
import stat
import tomllib
from collections.abc import Mapping
from dataclasses import dataclass, field, replace
from datetime import date
from pathlib import Path

from vector2.devtools.context.index import CodeIndex
from vector2.devtools.mcp.project import _credential_marker

FOLDER = "docs/decisions"
# A lesson is a mistake that must not come back.
KINDS = ("decision", "lesson")
_FILE = re.compile(r"([0-9]{4})-[a-z0-9]+(?:-[a-z0-9]+)*\.md")
_NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*")
_MOST_FILES, _MOST_BYTES, _MOST_ABOUT = 1000, 16 * 1024, 20
_MOST_TITLE, _MOST_WHY = 120, 4000


@dataclass(frozen=True, slots=True)
class Draft:
    """What somebody wants to write down."""

    title: str
    why: str
    kind: str = "decision"
    # Full names of the declarations that it explains.
    about: tuple[str, ...] = ()
    # The number of the decision that this one takes the place of.
    replaces: str = ""

    def __post_init__(self) -> None:
        texts = (self.title, self.why, self.kind, self.replaces, *self.about)
        if not all(isinstance(text, str) for text in texts) or _credential_marker("\n".join(texts)):
            raise ValueError("A decision has plain texts, and no secret in them.")
        if not 0 < len(self.title.strip()) <= _MOST_TITLE or not self.title.isprintable() or not _slug(self.title):
            raise ValueError(f"Give a title in one line of up to {_MOST_TITLE} characters.")
        if not 0 < len(self.why.strip()) <= _MOST_WHY or "\0" in self.why:
            raise ValueError(f"Say why, in up to {_MOST_WHY} characters.")
        if self.kind not in KINDS:
            raise ValueError("The kind is decision or lesson.")
        if self.replaces and not re.fullmatch(r"[0-9]{4}", self.replaces):
            raise ValueError("`replaces` is the number of a decision, such as 0003.")
        if len(self.about) > _MOST_ABOUT or not all(_NAME.fullmatch(name) and len(name) < 400 for name in self.about):
            raise ValueError("`about` has up to 20 names, such as features.orders.unit.Orders.")


@dataclass(frozen=True, slots=True)
class Decision:
    id: str
    title: str
    kind: str
    # "active", or "replaced" by a newer one.
    status: str
    date: str
    about: list[str]
    why: str
    # Names from `about` whose code changed or is gone since somebody confirmed this.
    stale: list[str] = field(default_factory=list)


def read_decisions(root: Path, index: CodeIndex) -> tuple[list[Decision], list[str]]:
    """All decisions, and the files that are not valid ones."""
    found, broken = {}, []
    for file in _files(root):
        try:
            one, replaces, seen = _parse(file.name, file.read_text(encoding="utf-8"))
        except (OSError, ValueError, TypeError, KeyError, AttributeError):
            broken.append(f"{FOLDER}/{file.name}")
            continue
        found[one.id] = replace(one, stale=_stale(index, seen)), replaces
    old = {replaces for _, replaces in found.values()}
    return [replace(one, status="replaced" if one.id in old else "active") for one, _ in found.values()], broken


def _files(root: Path) -> list[Path]:
    folder = root / FOLDER
    if (root / "docs").is_symlink() or folder.is_symlink() or not folder.is_dir():
        return []
    files = sorted(file for file in folder.iterdir() if _FILE.fullmatch(file.name))[:_MOST_FILES]
    return [file for file in files if stat.S_ISREG((info := file.lstat()).st_mode) and info.st_size <= _MOST_BYTES]


def _parse(name: str, text: str) -> tuple[Decision, str, dict[str, str]]:
    start, head, why = text.replace("\r\n", "\n").split("+++\n", 2)
    data = tomllib.loads(head)
    draft = Draft(data["title"], why.strip(), data["kind"], tuple(data["seen"]), data.get("replaces", ""))
    if start or type(data["date"]) is not date or not all(isinstance(value, str) for value in data["seen"].values()):
        raise ValueError(name)
    one = Decision(name[:4], draft.title, draft.kind, "active", data["date"].isoformat(), list(draft.about), draft.why)
    return one, draft.replaces, data["seen"]


def _stale(index: CodeIndex, seen: Mapping[str, str]) -> list[str]:
    return [name for name, digest in seen.items()
            if (symbol := index.symbols.get(name)) is None or symbol.digest != digest]


def write_text(root: Path, index: CodeIndex, draft: Draft, day: date) -> tuple[str, str]:
    """The path and text of the file for `draft`. Writes nothing."""
    known = [file.name[:4] for file in _files(root)]
    if missing := [name for name in draft.about if name not in index.symbols]:
        raise ValueError(f"There is no {missing[0]} in the code. Look for its full name with find_code.")
    if draft.replaces and draft.replaces not in known:
        raise ValueError(f"There is no decision {draft.replaces}.")
    number = max(map(int, known), default=0) + 1
    return f"{FOLDER}/{number:04}-{_slug(draft.title)}.md", _render(index, draft, day)


def confirm_text(root: Path, index: CodeIndex, number: str) -> tuple[Path, str]:
    """The same decision for the code as it is now. Names that are gone are left out."""
    for file in _files(root):
        if file.name.startswith(f"{number}-"):
            one, replaces, seen = _parse(file.name, file.read_text(encoding="utf-8"))
            about = tuple(name for name in seen if name in index.symbols)
            draft = Draft(one.title, one.why, one.kind, about, replaces)
            return file, _render(index, draft, date.fromisoformat(one.date))
    raise ValueError(f"There is no decision {number}.")


def _render(index: CodeIndex, draft: Draft, day: date) -> str:
    lines = ["+++", f"title = {_toml(draft.title.strip())}", f'kind = "{draft.kind}"', f"date = {day.isoformat()}"]
    if draft.replaces:
        lines.append(f'replaces = "{draft.replaces}"')
    lines += ["", "# The code this is about, as it was when somebody last confirmed it.", "[seen]"]
    lines += [f'"{name}" = "{index.symbols[name].digest}"' for name in draft.about]
    return "\n".join([*lines, "+++", "", draft.why.strip(), ""])


def _toml(text: str) -> str:
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'


def _slug(title: str) -> str:
    return "-".join(re.findall(r"[a-z0-9]+", title.lower()))[:60].strip("-")
