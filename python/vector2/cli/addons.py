"""`vector add <addon>` and `vector remove <addon>`.

An add-on changes only two files of the project:

- `pyproject.toml`: its extra, when it needs one (a line marked `# added by vector add NAME`).
- `vector.toml`: a commented block between `# >>> vector add NAME` and `# <<< vector add NAME`.

Both edits are idempotent. The commands show a diff, `--dry-run` writes nothing,
and `remove` refuses while code still imports the add-on. The table is the
add-on list of .new-vector-md/03-core-and-addons.md.
"""

import difflib
import re
from dataclasses import dataclass
from pathlib import Path

from vector2.core.errors import CliError

PYPROJECT = "pyproject.toml"
CONFIG = "vector.toml"
EXTRAS_HEADER = "[project.optional-dependencies]"
# Folders that are not the project's own code.
SKIP_PARTS = frozenset({".venv", "__pycache__", "node_modules"})


@dataclass(frozen=True)
class Addon:
    phase: str  # the phase that built it, or the phase that plans it
    built: bool
    modules: tuple[str, ...] = ()  # imports that count as using the add-on
    extra: str = ""  # the pyproject extra, "" when the add-on ships in the core
    requires: tuple[str, ...] = ()  # the pinned requirements of the extra


AGENT_REQUIRES = (
    '"httpx==0.29.0"',
    '"langchain==1.7.1"',
    '"langgraph==1.3.5"',
    '"certifi==2026.11.20"',
    '"meteorjson==3.13.0"',
    '"typing-extensions==4.16.0"',
)

ADDONS: dict[str, Addon] = {
    "ai": Addon("P49", True, modules=("vector2.ai.gateway",)),
    "langchain": Addon("P49", True, modules=("vector2.ai.langchain",), extra="agents", requires=AGENT_REQUIRES),
    "rag": Addon("P50", True, modules=("vector2.rag",)),
    "mcp": Addon("P27", True, modules=("vector2.ai.mcp",)),
    "grpc": Addon("P40", True, modules=("vector2.api.grpc",), extra="grpc", requires=('"protobuf==7.37.1"',)),
    "graphql": Addon(
        "P42", True, modules=("vector2.api.graphql",), extra="graphql", requires=('"graphql-core==3.3.2"',)
    ),
    "realtime": Addon("P38", True),
    "storage": Addon("P61", False),
    "mysql": Addon("P65", False),
    "sqlite": Addon("P65", False),
    "mongo": Addon("P65", False),
    "mail": Addon("P52", False),
    "files": Addon("P51", False),
    "mqtt": Addon("P56", False),
    "geo": Addon("P56", False),
    "otel": Addon("P55", False),
    "broker": Addon("", False),
}


@dataclass(frozen=True)
class Change:
    path: Path
    old: str
    new: str

    def diff(self) -> str:
        return "".join(
            difflib.unified_diff(
                self.old.splitlines(keepends=True),
                self.new.splitlines(keepends=True),
                fromfile=f"a/{self.path.name}",
                tofile=f"b/{self.path.name}",
            )
        )


@dataclass(frozen=True)
class Plan:
    changes: list[Change]
    notes: list[str]


def add_addons(names: list[str], folder: Path) -> Plan:
    """Plan `vector add` for each add-on in `names`. Writes nothing."""
    return _plan("add", names, folder)


def remove_addons(names: list[str], folder: Path) -> Plan:
    """Plan `vector remove` for each add-on in `names`. Writes nothing."""
    return _plan("remove", names, folder)


def write_changes(changes: list[Change]) -> None:
    for change in changes:
        change.path.write_text(change.new, encoding="utf-8", newline="\n")


def block_start(name: str) -> str:
    return f"# >>> vector add {name} (undo: vector remove {name})"


def block_end(name: str) -> str:
    return f"# <<< vector add {name}"


def extra_marker(name: str) -> str:
    return f"# added by vector add {name}"


def _plan(action: str, names: list[str], folder: Path) -> Plan:
    if not names:
        raise CliError(f"name the add-on to {action}. Known add-ons: {', '.join(ADDONS)}")
    addons = {name: _known(name, action) for name in names}
    texts: dict[Path, str] = {}
    originals: dict[Path, str] = {}
    notes: list[str] = []

    def read(path: Path) -> str:
        if path not in texts:
            texts[path] = path.read_text(encoding="utf-8")
            originals[path] = texts[path]
        return texts[path]

    for name, addon in addons.items():
        if action == "add":
            _add_one(name, addon, folder, read, texts, notes)
        else:
            _remove_one(name, addon, folder, read, texts, notes)
    changes = [Change(path, originals[path], texts[path]) for path in texts if texts[path] != originals[path]]
    return Plan(changes, notes)


def _known(name: str, action: str) -> Addon:
    addon = ADDONS.get(name)
    if addon is None:
        raise CliError(f"unknown add-on {name!r}. Known add-ons: {', '.join(ADDONS)}. Nothing was changed")
    if not addon.built:
        where = f"planned in {addon.phase}" if addon.phase else "not scheduled yet"
        raise CliError(f"add-on {name!r} is not built yet ({where}). Nothing was changed")
    return addon


def _require_file(folder: Path, name: str) -> Path:
    path = folder / name
    if not path.is_file():
        raise CliError(f"no {name} here. Run this in the folder of the project. Nothing was changed")
    return path


def _add_one(name, addon, folder, read, texts, notes) -> None:
    config = _require_file(folder, CONFIG)
    config_text = read(config)
    if addon.extra:
        pyproject = _require_file(folder, PYPROJECT)
        text = read(pyproject)
        if re.search(rf"^{re.escape(addon.extra)}\s*=", text, re.MULTILINE):
            notes.append(f"{name}: extra [{addon.extra}] is already in {PYPROJECT}")
        else:
            texts[pyproject] = _insert_extra(text, name, addon)
    else:
        notes.append(f"{name}: no extra needed, it ships in the core")
    if block_start(name) in config_text:
        notes.append(f"{name}: {CONFIG} already has the block")
    else:
        separator = "\n" if config_text and not config_text.endswith("\n") else ""
        if config_text:
            separator += "\n"
        note = f"# Add-on {name} (built in {addon.phase}). Its settings go in a section of its own."
        block = f"{block_start(name)}\n{note}\n{block_end(name)}\n"
        texts[config] = config_text + separator + block


def _insert_extra(text: str, name: str, addon: Addon) -> str:
    line = f"{addon.extra} = [{', '.join(addon.requires)}]  {extra_marker(name)}\n"
    lines = text.splitlines(keepends=True)
    if lines and not lines[-1].endswith("\n"):
        lines[-1] += "\n"
    for index, existing in enumerate(lines):
        if existing.strip() == EXTRAS_HEADER:
            lines.insert(index + 1, line)
            return "".join(lines)
    prefix = "" if not lines or lines[-1].strip() == "" else "\n"
    return "".join(lines) + f"{prefix}{EXTRAS_HEADER}\n{line}"


def _remove_one(name, addon, folder, read, texts, notes) -> None:
    users = _users_of(name, addon, folder)
    if users:
        raise CliError(
            f"{name} is still used by {', '.join(users)}. Remove that code first. Nothing was changed"
        )
    config = folder / CONFIG
    if config.is_file():
        config_text = read(config)
        if block_start(name) in config_text:
            texts[config] = _drop_block(config_text, name)
        else:
            notes.append(f"{name}: {CONFIG} has no block for it")
    if addon.extra and (folder / PYPROJECT).is_file():
        pyproject = folder / PYPROJECT
        text = read(pyproject)
        marked = [line for line in text.splitlines(keepends=True) if line.rstrip("\r\n").endswith(extra_marker(name))]
        if marked:
            texts[pyproject] = "".join(
                line for line in text.splitlines(keepends=True) if line not in marked
            )
        else:
            notes.append(f"{name}: extra [{addon.extra}] was not added by vector, so it stays")


def _drop_block(text: str, name: str) -> str:
    kept: list[str] = []
    skipping = False
    for line in text.splitlines(keepends=True):
        stripped = line.rstrip("\r\n")
        if stripped == block_start(name):
            skipping = True
            if kept and kept[-1].strip() == "":
                kept.pop()  # the blank line that add put before the block
            continue
        if skipping:
            if stripped == block_end(name):
                skipping = False
            continue
        kept.append(line)
    return "".join(kept)


def _users_of(name: str, addon: Addon, folder: Path) -> list[str]:
    if not addon.modules:
        return []
    pattern = re.compile(
        r"^\s*(?:from|import)\s+(?:" + "|".join(re.escape(m) for m in addon.modules) + r")\b",
        re.MULTILINE,
    )
    users = []
    for file in sorted(folder.rglob("*.py")):
        if SKIP_PARTS & set(file.relative_to(folder).parts):
            continue
        if pattern.search(file.read_text(encoding="utf-8", errors="replace")):
            users.append(file.relative_to(folder).as_posix())
    return users
