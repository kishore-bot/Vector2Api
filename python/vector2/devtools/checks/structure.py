"""Warnings about how a project is put together, for `vector check` and `vector build`.

It reads the source and loads nothing: imports that go in a circle, `shared/`
that depends on a feature, features that reach into each other, packages that
nobody imports or declares, and add-ons that are installed but not used.
"""

import ast
import re
import sys
import tomllib
from collections.abc import Iterator
from dataclasses import dataclass
from functools import cached_property
from importlib import metadata
from pathlib import Path

from vector2.devtools.scaffold.addons import ADDONS, SKIP_PARTS, _users_of
from vector2.devtools.checks.borders import cycles_of, edges_of
from vector2.devtools.checks.borders import Edge as Border
from vector2.devtools.checks.check import Finding

SHARED, FEATURES, SERVICES = "shared", "features", "services"
# `httpx>=0.28  # keep`: a package that is needed although no file imports it.
KEEP = re.compile(r"#\s*keep\b")


@dataclass(frozen=True, slots=True)
class Import:
    """One import. `early`: it runs when the file loads, so it can be part of a circle."""

    name: str
    line: int
    early: bool


@dataclass(frozen=True)
class Source:
    """A Python file of the project. `root` is where its imports start: the project, or a service."""

    root: Path
    path: Path
    file: str
    imports: tuple[Import, ...]

    @cached_property
    def module(self) -> str:
        parts = self.path.relative_to(self.root).with_suffix("").parts
        return ".".join(parts[:-1] if parts[-1] == "__init__" else parts)


def warnings_of(folder: Path) -> list[Finding]:
    """Everything that is worth a look. Nothing here stops the app."""
    folder = folder.resolve()
    sources = list(_sources(folder))
    found = [*_circles(sources), *_shared(sources), *_borders(folder), *_packages(folder, sources),
             *_addons(folder)]
    return sorted(found, key=lambda finding: (finding.file, finding.line, finding.message))


def _warn(file: str, line: int, message: str) -> Finding:
    return Finding(file, line, message, "warning")


# Reading


def _sources(folder: Path) -> Iterator[Source]:
    for path in sorted(folder.rglob("*.py")):
        inside = path.relative_to(folder)
        if SKIP_PARTS & set(inside.parts) or any(part.startswith(".") for part in inside.parts):
            continue
        service = inside.parts[0] == SERVICES and len(inside.parts) > 2
        root = folder.joinpath(*inside.parts[:2]) if service else folder
        try:
            tree = ast.parse(path.read_text(encoding="utf-8"))
        except (OSError, SyntaxError, UnicodeDecodeError):
            continue  # `vector check` reports these before
        package = path.relative_to(root).parent.parts
        yield Source(root, path, inside.as_posix(), tuple(_imports(tree, package, early=True)))


def _imports(node: ast.AST, package: tuple[str, ...], early: bool) -> Iterator[Import]:
    for child in ast.iter_child_nodes(node):
        now = early and not getattr(child, "is_lazy", False)
        if isinstance(child, ast.Import):
            yield from (Import(alias.name, child.lineno, now) for alias in child.names)
        elif isinstance(child, ast.ImportFrom):
            above = package[:len(package) - child.level + 1] if child.level else ()
            base = ".".join((*above, *filter(None, [child.module])))
            yield Import(base, child.lineno, now)
            yield from (Import(f"{base}.{alias.name}", child.lineno, now) for alias in child.names)
        elif isinstance(child, ast.If) and "TYPE_CHECKING" in ast.unparse(child.test):
            yield from _imports(ast.Module(child.body, []), package, False)
            yield from _imports(ast.Module(child.orelse, []), package, early)
        else:
            function = isinstance(child, ast.FunctionDef | ast.AsyncFunctionDef | ast.Lambda)
            yield from _imports(child, package, early and not function)


# The code


def _circles(sources: list[Source]) -> Iterator[Finding]:
    """Files that import each other while they load."""
    known = {(source.root, source.module): source for source in sources}
    edges = []
    for source in sources:
        for item in source.imports:
            target = known.get((source.root, item.name))
            if item.early and target is not None and target is not source:
                edges.append(Border(source.file, target.file, source.file, item.line, item.name, ""))
    for group in cycles_of(edges):
        first = next(edge for edge in edges if edge.source == group[0] and edge.target in group)
        yield _warn(first.file, first.line,
                    f"{', '.join(group)} import each other. Move what they share into a file of its own, "
                    "or write `lazy import` for one of them")


def _shared(sources: list[Source]) -> Iterator[Finding]:
    """`shared/` is the core of a project: features use it, never the other way round."""
    for source in sources:
        if source.module.split(".")[0] != SHARED:
            continue
        lines = {item.line: item.name for item in reversed(source.imports) if item.name.split(".")[0] == FEATURES}
        for line, name in lines.items():
            yield _warn(source.file, line, f"{SHARED}/ imports {name}, but features build on {SHARED}/. "
                                           f"Move this code into the feature")


def _borders(folder: Path) -> Iterator[Finding]:
    for edge in edges_of(folder):
        if edge.breaks:
            yield _warn(edge.file, edge.line, f"{edge.source} imports {edge.what}: {edge.breaks}")


# The packages


def _packages(folder: Path, sources: list[Source]) -> Iterator[Finding]:
    file = folder / "pyproject.toml"
    project = _toml(file).get("project", {})
    if "dependencies" not in project:
        return
    lines = file.read_text(encoding="utf-8").splitlines()
    declared = {_plain(name): name for text in project["dependencies"] if (name := _name(text))}
    extras = project.get("optional-dependencies", {}).values()
    optional = {_plain(_name(text)) for group in extras for text in group}
    owners = metadata.packages_distributions()
    own = {source.module.split(".")[0] for source in sources} | {"vector2"}
    used: set[str] = set()
    missing: dict[str, tuple[str, int]] = {}
    for source in sources:
        for item in source.imports:
            top = item.name.split(".")[0]
            if not top or top in own or top in sys.stdlib_module_names:
                continue
            packages = {_plain(owner) for owner in owners.get(top, [top])}
            used |= packages
            if not packages & (declared.keys() | optional) and not {"tests", "scripts"} & set(Path(source.file).parts):
                missing.setdefault(top, (source.file, item.line))
    for top, (where, line) in missing.items():
        yield _warn(where, line, f"{top} is imported, but pyproject.toml does not list its package. "
                                 "Add it to [project] dependencies")
    needed = {_plain("vector2api"), *used}
    for plain, name in declared.items():
        line = next((at for at, text in enumerate(lines, 1) if re.search(rf"[\"']{re.escape(name)}\b", text)), 0)
        if plain not in needed and not (line and KEEP.search(lines[line - 1])):
            yield _warn(file.name, line, f"nothing imports the package {name}. Remove it, or write `# keep` on its line")


def _addons(folder: Path) -> Iterator[Finding]:
    """Extras of add-ons that no code and no setting uses."""
    file = folder / "pyproject.toml"
    extras = _toml(file).get("project", {}).get("optional-dependencies", {})
    settings = set(_words(_toml(folder / "vector.toml")))
    for extra in extras:
        names = [name for name, addon in ADDONS.items() if addon.extra == extra]
        if names and not any(name in settings or _users_of(name, ADDONS[name], folder) for name in names):
            text = file.read_text(encoding="utf-8").splitlines()
            line = next((at for at, row in enumerate(text, 1) if re.match(rf"{re.escape(extra)}\s*=", row)), 0)
            yield _warn(file.name, line, f"the add-on {names[0]} is installed, but nothing uses it. "
                                         f"Run: vector remove {names[0]}")


def _words(table: dict) -> Iterator[str]:
    """The names of the parts that are on: sections, switches that are true, and text values."""
    for key, value in table.items():
        if isinstance(value, dict):
            yield key
            yield from _words(value)
        elif value is True:
            yield key
        elif isinstance(value, str):
            yield value


def _toml(file: Path) -> dict:
    try:
        return tomllib.loads(file.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError, UnicodeDecodeError):
        return {}  # no file, or one that `vector check` reports


def _name(requirement: str) -> str:
    found = re.match(r"\s*([A-Za-z0-9._-]+)", requirement)
    return found[1] if found else ""


def _plain(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()
