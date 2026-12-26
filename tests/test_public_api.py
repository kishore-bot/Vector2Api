"""The names that stay the same in 1.x (docs/dev/stability.md), and the imports that the docs show."""

import ast
import importlib
import pkgutil
import re
import textwrap
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

import pytest

import vector2

ROOT = Path(__file__).parent.parent
PAGES = sorted([*ROOT.glob("docs/dev/*.md"), *ROOT.glob("docs/ai/*.md"), *ROOT.glob("docs/pypi/*.md"),
                ROOT / "README.md", ROOT / "llms-full.txt"])
SAMPLES = sorted(ROOT.glob("examples/**/*.py"))
STABLE = (ROOT / "docs/dev/stability.md").read_text(encoding="utf-8")
MODULES = frozenset(re.findall(r"^\| `(vector2[\w.]*)` \|", STABLE, re.M))


@dataclass(frozen=True, slots=True)
class Use:
    """`from module import name`, as a page or a sample has it."""

    where: str
    module: str
    name: str


def uses(where: str, code: str) -> Iterator[Use]:
    for node in ast.walk(ast.parse(code)):
        if isinstance(node, ast.ImportFrom) and (node.module or "").split(".")[0] == "vector2":
            yield from (Use(where, node.module, each.name) for each in node.names)
        elif isinstance(node, ast.Import):
            yield from (Use(where, each.name, "") for each in node.names if each.name.split(".")[0] == "vector2")


def imports_of(page: Path) -> Iterator[Use]:
    """Only the import lines: some blocks show a part of a file, which is no complete Python."""
    for block in re.findall(r"^[ >]*```python[^\n]*\n(.*?)^[ >]*```", page.read_text(encoding="utf-8-sig"), re.S | re.M):
        for line in re.findall(r"^\s*(?:from vector2[\w.]* import (?:\([^)]*\)|[^\n]*)|import vector2[^\n]*)", block, re.M):
            yield from uses(page.name, textwrap.dedent(line).strip())


USED = [*(use for page in PAGES for use in imports_of(page)),
        *(use for file in SAMPLES for use in uses(file.name, file.read_text(encoding="utf-8-sig")))]


def test_every_import_in_the_docs_exists():
    assert len(USED) > 100
    missing = []
    for use in USED:
        module = importlib.import_module(use.module)
        if use.name and not hasattr(module, use.name):
            try:
                importlib.import_module(f"{use.module}.{use.name}")
            except ImportError:
                missing.append(use)
    assert missing == []


def test_the_docs_show_stable_modules_only():
    assert [use for use in USED if use.module not in MODULES] == []


@pytest.mark.parametrize("module", sorted(MODULES))
def test_a_stable_module_can_be_imported(module):
    importlib.import_module(module)


def needs_another_package(module: str) -> bool:
    """Whether a module is there, but its optional package, such as LangChain, is not installed."""
    try:
        importlib.import_module(module)
    except ModuleNotFoundError as error:
        return error.name is not None and error.name.split(".")[0] != "vector2"
    return False


def test_every_path_that_a_guide_names_exists():
    """Such as `vector2.web.client.Client`. The stability page also names what is internal."""
    paths = {path for page in PAGES for path in re.findall(r"`(vector2(?:\.\w+)+)", page.read_text(encoding="utf-8-sig"))}
    assert len(paths) > 40
    missing = []
    for path in sorted(paths):
        try:
            pkgutil.resolve_name(path)
        except (ImportError, AttributeError):
            if not needs_another_package(path):
                missing.append(path)
    assert missing == []


def test_the_three_lists_of_public_names_are_the_same():
    """`_LAZY` is for Python, `__all__` and the imports for type checkers are for editors."""
    tree = ast.parse(Path(vector2.__file__).read_text(encoding="utf-8"))
    typed = {name.name: node.module for part in tree.body if isinstance(part, ast.If)
             for node in part.body if isinstance(node, ast.ImportFrom) for name in node.names}
    assert set(vector2.__all__) == set(vector2._LAZY) == set(typed)
    assert len(vector2.__all__) == len(set(vector2.__all__))
    for name in vector2.__all__:
        assert getattr(vector2, name) is getattr(importlib.import_module(typed[name]), name)
