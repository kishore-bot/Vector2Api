"""Who may import whom in `python/vector2`. It reads the source and imports nothing.

To add a rule, give `Architecture` one more object with a `broken` method (see `RULES`).
"""

import ast
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

import pytest

SOURCE = Path(__file__).parent.parent / "python"
# "load": runs when the module is imported. "late": in a function, or `lazy`. "type": only for type checkers.
LOAD, LATE, TYPE = "load", "late", "type"


@dataclass(frozen=True, slots=True)
class Import:
    source: str
    target: str
    line: int
    when: str

    def __str__(self) -> str:
        return f"{self.source}:{self.line} imports {self.target}"


def package_of(module: str) -> str:
    return module.split(".")[1] if "." in module else "(root)"


class Code:
    """The modules of the framework under `root`, and their imports of each other."""

    def __init__(self, root: Path):
        self._files: dict[str, Path] = {}
        for file in sorted((root / "vector2").rglob("*.py")):
            parts = file.relative_to(root).with_suffix("").parts
            self._files[".".join(parts[:-1] if parts[-1] == "__init__" else parts)] = file
        self.imports = [found for name in self._files for found in self._read(name)]

    def _read(self, name: str) -> Iterator[Import]:
        tree = ast.parse(self._files[name].read_text(encoding="utf-8-sig"))
        yield from self._walk(name, tree, LOAD)

    def _walk(self, name: str, node: ast.AST, when: str) -> Iterator[Import]:
        if isinstance(node, (ast.Import, ast.ImportFrom)):
            now = LATE if when == LOAD and getattr(node, "is_lazy", 0) else when
            for target in dict.fromkeys(map(self._module, self._wanted(name, node))):
                if target and target != name:
                    yield Import(name, target, node.lineno, now)
        elif isinstance(node, ast.If) and ast.unparse(node.test).endswith("TYPE_CHECKING"):
            for child in node.body:
                yield from self._walk(name, child, TYPE)
            for child in node.orelse:
                yield from self._walk(name, child, when)
        else:
            if when == LOAD and isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)):
                when = LATE
            for child in ast.iter_child_nodes(node):
                yield from self._walk(name, child, when)

    def _wanted(self, name: str, node: ast.Import | ast.ImportFrom) -> list[str]:
        if isinstance(node, ast.Import):
            return [alias.name for alias in node.names]
        base = node.module or ""
        if node.level:
            parts = name.split(".")
            if self._files[name].name != "__init__.py":
                parts = parts[:-1]
            base = ".".join(parts[: len(parts) - node.level + 1] + ([base] if base else []))
        return [f"{base}.{alias.name}" for alias in node.names]

    def _module(self, wanted: str) -> str:
        """The longest start of `wanted` that is a module: `from a import b` may name either."""
        if wanted.split(".")[0] != "vector2":
            return ""
        while wanted and wanted not in self._files:
            wanted = wanted.rpartition(".")[0]
        return wanted


class Rule(Protocol):
    def broken(self, code: Code) -> list[str]:
        """One message for each way the code breaks the rule."""
        ...


def circles(edges: set[tuple[str, str]]) -> list[frozenset[str]]:
    """The groups of names that all reach each other."""
    after: dict[str, set[str]] = {}
    for source, target in edges:
        after.setdefault(source, set()).add(target)
    reach: dict[str, set[str]] = {}
    for start in after:
        seen, todo = set(), [start]
        while todo:
            for one in after.get(todo.pop(), ()):
                if one not in seen:
                    seen.add(one)
                    todo.append(one)
        reach[start] = seen
    groups = {frozenset(one for one in reach[start] if start in reach.get(one, ()))
              for start in reach if start in reach[start]}
    return sorted(groups, key=sorted)


@dataclass(frozen=True, slots=True)
class OnlyEntryPointsImport:
    """A package that the rest of the framework never imports, not even inside a function."""

    package: str
    entry_points: frozenset[str]

    def broken(self, code: Code) -> list[str]:
        return [f"{one}. Only {', '.join(sorted(self.entry_points))} may import `{self.package}`; "
                "move the shared code out of it."
                for one in code.imports
                if package_of(one.target) == self.package and package_of(one.source) != self.package
                and one.source not in self.entry_points and not one.source.endswith(".__main__")]


@dataclass(frozen=True, slots=True)
class NeverImports:
    source: str
    target: str

    def broken(self, code: Code) -> list[str]:
        return [f"{one}. `{self.source}` must not import `{self.target}`: `{self.target}` imports it."
                for one in code.imports
                if package_of(one.source) == self.source and package_of(one.target) == self.target]


@dataclass(frozen=True, slots=True)
class CoreAsksParts:
    """The core imports no feature. A feature registers a `Part` instead, see `vector2.core.parts`."""

    base: frozenset[str]
    # The wrapping of a request (access, batch, transaction) has a fixed order, and the core keeps it.
    known: frozenset[tuple[str, str]]

    def broken(self, code: Code) -> list[str]:
        return [f"{one}. Give the feature a method in its `Part` instead."
                for one in code.imports
                if package_of(one.source) == "core" and package_of(one.target) not in self.base
                and one.when != TYPE and (one.source, one.target) not in self.known]


@dataclass(frozen=True, slots=True)
class NoPackageCircle:
    """Packages may not import each other in a circle at load time, except inside `allowed`."""

    allowed: frozenset[str]

    def broken(self, code: Code) -> list[str]:
        loads = [one for one in code.imports
                 if one.when == LOAD and package_of(one.source) != package_of(one.target)]
        edges = {(package_of(one.source), package_of(one.target)) for one in loads}
        return [f"Packages import each other in a circle: {', '.join(sorted(group))}. Through: "
                + "; ".join(str(one) for one in loads
                            if package_of(one.source) in group and package_of(one.target) in group
                            and not {package_of(one.source), package_of(one.target)} <= self.allowed)
                for group in circles(edges) if not group <= self.allowed]


@dataclass(frozen=True, slots=True)
class NoModuleCircle:
    def broken(self, code: Code) -> list[str]:
        loads = [one for one in code.imports if one.when == LOAD]
        return [f"Modules import each other in a circle: {', '.join(sorted(group))}. Through: "
                + "; ".join(str(one) for one in loads if one.source in group and one.target in group)
                for group in circles({(one.source, one.target) for one in loads})]


class Architecture:
    """The code and the rules it has to keep."""

    def __init__(self, root: Path, rules: tuple[Rule, ...]):
        self._code = Code(root)
        self._rules = rules

    def broken(self) -> list[str]:
        return [message for rule in self._rules for message in rule.broken(self._code)]


RULES: tuple[Rule, ...] = (
    OnlyEntryPointsImport("cli", frozenset({"vector2.testing_plugin"})),
    NeverImports("devtools", "ai"),
    CoreAsksParts(frozenset({"core", "config", "runtime", "(root)"}), frozenset({
        ("vector2.core.graph.graph", "vector2.data.db"),
        ("vector2.core.plan", "vector2.authz.guard"),
        ("vector2.core.plan", "vector2.data.batch"),
        ("vector2.core.plan", "vector2.data.tx"),
        ("vector2.core.unit", "vector2.data.select"),
    })),
    NoPackageCircle(frozenset({"core", "config", "runtime"})),
    NoModuleCircle(),
)


def test_the_framework_keeps_its_architecture():
    broken = Architecture(SOURCE, RULES).broken()
    assert not broken, "\n".join(broken)


def _tree(root: Path, files: dict[str, str]) -> Path:
    for name, source in files.items():
        file = root / "vector2" / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(source, encoding="utf-8")
    return root


@pytest.mark.parametrize(("files", "said"), [
    ({"api/a.py": "def f():\n    from vector2.cli import b\n", "cli/b.py": ""}, "may import `cli`"),
    ({"core/a.py": "def f():\n    from vector2.mail import b\n", "mail/b.py": ""}, "in its `Part` instead"),
    ({"devtools/a.py": "from vector2.ai.b import c\n", "ai/b.py": "c = 1\n"}, "must not import `ai`"),
    ({"web/a.py": "from vector2.observe import b\n", "observe/b.py": "",
      "observe/c.py": "import vector2.web.d\n", "web/d.py": ""}, "Packages import each other"),
    ({"web/a.py": "from . import b\n", "web/b.py": "from vector2.web.a import x\n"}, "Modules import each other"),
])
def test_each_rule_finds_what_it_forbids(tmp_path, files, said):
    broken = Architecture(_tree(tmp_path, files), RULES).broken()
    assert any(said in message for message in broken), broken


def test_late_and_type_imports_and_the_core_group_make_no_circle(tmp_path):
    files = {
        "core/a.py": "from vector2.config import b\n",
        "config/b.py": "",
        "config/c.py": "from vector2.core import d\n",
        "core/d.py": "",
        "web/e.py": "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from vector2.web import f\n",
        "web/f.py": "def g():\n    from vector2.web import e\n",
        "testing_plugin.py": "from vector2.cli import h\n",
        "cli/h.py": "",
    }
    assert Architecture(_tree(tmp_path, files), RULES).broken() == []
