"""The answer of a model, read into the class of `answer=`. Declaration work of the
AI module, without a provider."""

import importlib.util
from dataclasses import dataclass
from pathlib import Path

import pytest

# The file alone: the module `ai` need not be installed.
_spec = importlib.util.spec_from_file_location(
    "ai_schema", Path(__file__).parents[2] / "modules/ai/gateway/python/vector2/ai/_schema.py"
)
_schema = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_schema)


@dataclass
class Count:
    many: int
    share: float = 0.0


def test_a_number_that_no_column_holds_is_a_wrong_answer():
    for most in (2**63 - 1, -(2**63)):
        assert _schema.decode(Count, f'{{"many": {most}, "share": 1}}').many == most
    for field, text in [
        ("many", f'{{"many": {2**63}, "share": 1}}'),
        ("many", f'{{"many": {-(2**63) - 1}, "share": 1}}'),
        ("share", '{"many": 1, "share": 1' + "0" * 400 + "}"),
    ]:
        with pytest.raises(ValueError, match=f"Count.{field}"):
            _schema.decode(Count, text)
    assert _schema.decode(Count, '{"many": 1, "share": 100000000000000000000}').share == 1e20
