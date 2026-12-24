"""Every Python example in the test-classes section of docs/dev/testing.md runs here, the way
test_dependency_docs.py runs the injection guide. A block whose first line is `# raises: text` must
stop at import with a SetupError that contains that text. Any other block runs its test classes,
and each `@cases` row runs once."""

import inspect
import re
import sys
import types
from pathlib import Path

import pytest
from vector2.testing import SetupError

DOC = Path(__file__).resolve().parents[1] / "docs" / "dev" / "testing.md"
SECTION = DOC.read_text(encoding="utf-8").split("## 💉 Test classes with injection", 1)[1].split("\n## ", 1)[0]
BLOCKS = re.findall(r"```python\n(.*?)```", SECTION, re.DOTALL)


def raises_text(code: str) -> str | None:
    match = re.match(r"# raises: (.*)", code.splitlines()[0])
    return None if match is None else match.group(1)


def run_test_classes(module: types.ModuleType) -> int:
    """Run each `test_` method of each `Test` class of the example, once per `@cases` row."""
    ran = 0
    for cls in list(vars(module).values()):
        if not (inspect.isclass(cls) and cls.__module__ == module.__name__ and cls.__name__.startswith("Test")):
            continue
        for name, method in list(vars(cls).items()):
            if not name.startswith("test_"):
                continue
            rows: list[dict[str, object]] = [{}]
            for mark in getattr(method, "pytestmark", []):
                if mark.name == "parametrize":
                    names = [part.strip() for part in mark.args[0].split(",")]
                    rows = [dict(zip(names, row.values)) for row in mark.args[1]]
            for kwargs in rows:
                method(cls(), **kwargs)
                ran += 1
    return ran


@pytest.mark.parametrize("index", range(len(BLOCKS)))
def test_example_runs(index, monkeypatch):
    code = BLOCKS[index]
    expected = raises_text(code)
    # A module of its own, in sys.modules, so that the type hints and the automatic lookup see it.
    name = f"testing_doc_block_{index}"
    module = types.ModuleType(name)
    sys.modules[name] = module
    try:
        compiled = compile(code, f"testing.md block {index + 1}", "exec")
        if expected is not None:
            with pytest.raises(SetupError, match=re.escape(expected)):
                exec(compiled, module.__dict__)  # noqa: S102 - the docs' own examples
        else:
            exec(compiled, module.__dict__)  # noqa: S102 - the docs' own examples
            assert run_test_classes(module) >= 1
    finally:
        sys.modules.pop(name, None)


def test_the_section_has_the_examples_it_promises():
    for feature in ("@app_test", "@unit_test", "Fake[Mail]", "@cases", "# raises:", "answer(", "calls("):
        assert feature in SECTION, feature
    assert len(BLOCKS) >= 4
