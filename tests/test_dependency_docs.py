"""Every Python example in docs/dev/dependency-injection.md runs here. A block whose
header says `# raises: text` must stop at start with that text. `# flavor: name`
sets the flavor for that block."""

import asyncio
import functools
import os
import re
import sys
import types
from pathlib import Path

import pytest
from vector2 import StartupError

DOC = Path(__file__).resolve().parents[1] / "docs" / "dev" / "dependency-injection.md"
BLOCKS = re.findall(r"```python\n(.*?)```", DOC.read_text(encoding="utf-8"), re.DOTALL)


def header(code: str) -> dict[str, str]:
    """The `# key: value` lines at the top of a block."""
    found = {}
    for line in code.splitlines():
        match = re.match(r"# (raises|flavor): (.*)", line)
        if match is None:
            break
        found[match.group(1)] = match.group(2)
    return found


@pytest.mark.parametrize("index", range(len(BLOCKS)))
def test_example_runs(index, monkeypatch):
    code = BLOCKS[index]
    marks = header(code)
    monkeypatch.setenv("VECTOR_FLAVOR", marks.get("flavor", "dev"))
    if sys.platform == "win32":  # as the guide says for Windows
        monkeypatch.setattr(asyncio, "run", functools.partial(asyncio.run, loop_factory=asyncio.SelectorEventLoop))
    # A module of its own, in sys.modules, so that automatic lookup sees the providers.
    name = f"di_doc_block_{index}"
    module = types.ModuleType(name)
    sys.modules[name] = module
    try:
        compiled = compile(code, f"{DOC.name} block {index + 1}", "exec")
        if "raises" in marks:
            with pytest.raises(StartupError, match=re.escape(marks["raises"])):
                exec(compiled, module.__dict__)  # noqa: S102 - the docs' own examples
        else:
            exec(compiled, module.__dict__)  # noqa: S102 - the docs' own examples
    finally:
        sys.modules.pop(name, None)


def test_the_doc_has_examples_for_each_feature():
    text = DOC.read_text(encoding="utf-8")
    for feature in ("@provider", "scope=\"request\"", "Named(", "gives=", "replace=", "list[", "flavor=", "# raises:"):
        assert feature in text, feature
    assert len(BLOCKS) >= 15
    assert os.path.exists(DOC)
