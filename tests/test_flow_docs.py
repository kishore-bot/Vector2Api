"""Runs the examples marked `python run` in docs/dev/coroutines-and-flow.md."""

import ast
import re
from pathlib import Path

import pytest

GUIDE = Path(__file__).resolve().parents[1] / "docs" / "dev" / "coroutines-and-flow.md"
BLOCK = re.compile(r"```python run\n(.*?)```", re.S)


def examples() -> list[str]:
    return BLOCK.findall(GUIDE.read_text(encoding="utf-8"))


def test_the_guide_has_runnable_examples():
    assert len(examples()) >= 4


@pytest.mark.parametrize("index", range(4))
async def test_each_example_runs_as_written(index):
    blocks = examples()
    source = blocks[index]
    code = compile(source, f"coroutines-and-flow.md#{index}", "exec", flags=ast.PyCF_ALLOW_TOP_LEVEL_AWAIT)
    namespace: dict = {}
    result = eval(code, namespace)
    if result is not None:
        await result
