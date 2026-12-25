"""The files that the running task may change, set by the operator.

`vector agent task start "refunds" --allow features/orders --allow tests/test_orders.py`
stores the allowed paths and a fingerprint of every file in the private Guard
folder. The hook refuses an edit elsewhere before it happens. The Guard compares
the fingerprints afterwards, so a change made from the shell is found too.

This keeps an agent on its task. It is not a wall against a program that runs as
the same user and wants to break out.
"""

import hashlib
import json
import os
import stat
import sys
from collections.abc import Iterable, Iterator
from dataclasses import asdict, dataclass
from datetime import UTC, datetime
from pathlib import Path, PurePosixPath

from vector2.cli import guard_store

FILE = "task.json"
CODE = "G109"
_LIMIT = 16 * 1024 * 1024
_MOST_FILES, _MOST_HASHED = 50_000, 4 * 1024 * 1024
_MOST_ALLOWED, _MOST_NAME, _MOST_PATH = 64, 120, 200
# Tools and running apps write these all the time.
_SKIP = {".git", ".vector", ".venv", "venv", "node_modules", "__pycache__", ".pytest_cache", ".ruff_cache",
         ".mypy_cache", "target", "dist", "build"}
_NOISE = (".pyc", ".log", ".db", ".sqlite", ".sqlite3", "-wal", "-shm", "-journal")
# Only the operator changes these, whatever the task is.
_OPERATOR = ("vector.guard.toml", ".vector", ".git", "docs/decisions")


@dataclass(frozen=True, slots=True)
class Task:
    name: str
    allow: tuple[str, ...]
    started: str
    # Every file of the project when the task began, with its fingerprint.
    files: dict[str, str]

    def allows(self, path: str) -> bool:
        """`features/order` allows `features/order/unit.py`, and not `features/orders/unit.py`."""
        parts = PurePosixPath(path).parts
        return any(parts[:len(allowed)] == allowed for allowed in (PurePosixPath(one).parts for one in self.allow))


def start(root: Path, name: str, allow: Iterable[str]) -> Task:
    """Begins a task. The caller has asked the operator."""
    if not 0 < len(name) <= _MOST_NAME or not name.isprintable():
        raise ValueError(f"Give the task a name in one line of up to {_MOST_NAME} characters.")
    paths = tuple(dict.fromkeys(_clean(path) for path in allow))
    if not 0 < len(paths) <= _MOST_ALLOWED:
        raise ValueError(f"Allow 1 to {_MOST_ALLOWED} files or folders with --allow.")
    if current(root) is not None:
        raise ValueError("Another task is running. End it with vector agent task end.")
    task = Task(name, paths, datetime.now(UTC).isoformat(timespec="seconds"), _fingerprints(root))
    _save(root, task)
    return task


def current(root: Path) -> Task | None:
    """The running task. A file that is there and cannot be trusted is a `ValueError`."""
    if not os.path.lexists(root / ".vector" / "guard" / FILE):
        return None
    with guard_store._project(root.absolute()) as project, guard_store._storage(project) as store:
        data = None if store is None else guard_store._read(store, FILE, _LIMIT, private=True)
    if data is None:
        return None
    try:
        task = Task(**json.loads(data))
        if not task.allow or not all(_clean(path) == path for path in task.allow) or type(task.files) is not dict:
            raise ValueError
    except (TypeError, ValueError, RecursionError):
        raise ValueError("The task file is damaged. End the task with vector agent task end.") from None
    return task


def end(root: Path) -> None:
    """Removes the task, also a damaged one. The caller has asked the operator."""
    with guard_store._project(root.absolute()) as project, guard_store._storage(project, write=True) as store:
        try:
            os.unlink(FILE, dir_fd=store)
        except FileNotFoundError:
            raise ValueError("No task is running.") from None


def accept(root: Path, paths: Iterable[str]) -> None:
    """Counts a change of the operator, such as an applied decision, as the state before the task."""
    if (task := current(root)) is None:
        return
    files = dict(task.files)
    for path in paths:
        if (found := _fingerprint(root / path)) is None:
            files.pop(path, None)
        else:
            files[path] = found
    _save(root, Task(task.name, task.allow, task.started, files))


def outside(task: Task | None, paths: Iterable[str]) -> list[str]:
    """Those of `paths` that `task` may not change. Without a task there is no limit."""
    return [] if task is None else [path for path in paths if not task.allows(path)]


def changed_outside(root: Path) -> list[str]:
    """Files that were changed, added or removed since the task began, and are not part of it."""
    task = current(root)
    if task is None:
        return []
    now = _fingerprints(root)
    changed = {path for path, found in now.items() if task.files.get(path) != found} | (task.files.keys() - now.keys())
    return sorted(path for path in changed if not task.allows(path))


def refusal(folder: Path, base: Path, targets: Iterable[str]) -> str | None:
    """Why an editor may not write `targets`, for the hook. `folder` is inside the project."""
    root = next((one for one in (folder, *folder.parents[:12])
                 if os.path.lexists(one / ".vector" / "guard" / FILE)), None)
    if root is None:
        return None
    try:
        task = current(root)
    except (OSError, ValueError):
        return "Vector Guard cannot read the running task. The operator can end it with vector agent task end."
    if task is None:
        return None
    paths = list(targets)
    if not paths:
        return "Vector Guard found no file name in this edit, and a task limits the files that may change."
    real = Path(os.path.realpath(root))
    for path in paths:
        # A link inside an allowed folder must not lead out of it.
        target = Path(os.path.realpath(base / path))
        if target.is_relative_to(real) and not task.allows(target.relative_to(real).as_posix()):
            return (f"This edit is outside the task. It may change only: {', '.join(task.allow)}. "
                    "Reuse the code there, or ask the operator to widen the task.")
    return None


def _clean(path: object) -> str:
    if not isinstance(path, str) or not 0 < len(path) <= _MOST_PATH or not path.isprintable() or "\\" in path:
        raise ValueError("A path of a task is relative, with / between its parts.")
    clean = PurePosixPath(path)
    if clean.is_absolute() or ".." in clean.parts or not clean.parts:
        raise ValueError("A path of a task is inside the project, and not the whole project.")
    if any(clean.parts[:len(own)] == own for own in (PurePosixPath(one).parts for one in _OPERATOR)):
        raise ValueError(f"Only the operator changes {clean}.")
    return clean.as_posix()


def _save(root: Path, task: Task) -> None:
    data = json.dumps(asdict(task), separators=(",", ":")).encode()
    if len(data) > _LIMIT:
        raise ValueError("The project has too many files for a task.")
    with guard_store._project(root.absolute()) as project, guard_store._storage(project, write=True) as store:
        guard_store._replace(store, FILE, data)


def _fingerprints(root: Path) -> dict[str, str]:
    found = {}
    for path in _walk(root):
        if len(found) >= _MOST_FILES:
            raise ValueError("The project has too many files for a task.")
        if (value := _fingerprint(path)) is not None:
            found[path.relative_to(root).as_posix()] = value
    return found


def _walk(folder: Path) -> Iterator[Path]:
    with os.scandir(folder) as entries:
        for entry in entries:
            if entry.is_dir(follow_symlinks=False):
                if entry.name not in _SKIP:
                    yield from _walk(Path(entry.path))
            elif not entry.name.endswith(_NOISE):
                yield Path(entry.path)


def _fingerprint(path: Path) -> str | None:
    try:
        info = path.lstat()
        if stat.S_ISLNK(info.st_mode):
            return f"link {os.readlink(path)}"
        if not stat.S_ISREG(info.st_mode):
            return "other"
        if info.st_size > _MOST_HASHED:
            return f"large {info.st_size} {info.st_mtime_ns}"
        return hashlib.sha256(path.read_bytes()).hexdigest()
    except FileNotFoundError:
        return None


def command(root: Path, args) -> int:
    """`vector agent task start | show | end`, for the operator."""
    from vector2.cli.agent_change import _safe

    try:
        if args.step == "show":
            task = current(root)
            outside_now = [] if task is None else changed_outside(root)
            found = {"task": None if task is None else task.name, "allow": [] if task is None else task.allow,
                     "changed_outside": outside_now[:100]}
            print(json.dumps(found))
            return 1 if outside_now else 0
        if args.step == "start":
            question = f"Task {args.name!r} may change only {', '.join(args.allow)}."
        else:
            left = _left(root)
            question = f"End the task. {len(left)} files outside of it were changed" + (f": {', '.join(left[:20])}" if left
                                                                                       else ".")
        if not _asked(_safe(question)):
            print("Nothing changed.", file=sys.stderr)
            return 1
        if args.step == "start":
            start(root, args.name, args.allow)
        else:
            end(root)
        guard_store.audit(root, "task", f"task_{args.step}", "ALLOW", [])
    except (OSError, ValueError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print("The task is running." if args.step == "start" else "The task has ended.")
    return 0


def _left(root: Path) -> list[str]:
    try:
        return changed_outside(root)
    except ValueError:
        return []


def _asked(question: str) -> bool:
    if not sys.stdin.isatty() or not sys.stderr.isatty():
        print("This needs an interactive terminal.", file=sys.stderr)
        return False
    print(f"{question}\nType APPROVE and press Enter: ", end="", file=sys.stderr, flush=True)
    return sys.stdin.readline(64) == "APPROVE\n"
