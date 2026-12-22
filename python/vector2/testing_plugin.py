"""Pytest collection and fixtures for vector test."""

import pytest

from vector2.cli.test_command import MARKERS
from vector2.config.settings import _test_database


def pytest_configure(config):
    for name in MARKERS:
        config.addinivalue_line("markers", f"{name}: Vector test selection")
    config.addinivalue_line("python_files", "scenario_*.py")


@pytest.hookimpl(tryfirst=True)
def pytest_pycollect_makeitem(collector, name, obj):
    if (isinstance(collector, (pytest.Module, pytest.Class))
            and getattr(obj, "__vector_scenario__", False) is True and not name.startswith("_")):
        # Use pytest's normal fixture and parametrization machinery. A
        # decorated name is treated as a test regardless of its prefix.
        return list(collector._genfunctions(name, obj))
    return None


@pytest.fixture
def vector_database():
    """Return the dev test connection settings for this run."""
    database = _test_database.get()
    if database is None:
        pytest.skip("requires vector test --database")
    return database
