"""The helpers of tests/python: `serving` and the runner of async tests."""

import importlib.util
from pathlib import Path

_SHARED = Path(__file__).parents[2] / "python" / "conftest.py"
_spec = importlib.util.spec_from_file_location("shared_conftest", _SHARED)
_shared = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_shared)
pytest_pyfunc_call, serving = _shared.pytest_pyfunc_call, _shared.serving
