"""The pytest plugin: the fixtures `app` and `client`. Load it in conftest.py:

    pytest_plugins = ["vector2.testing.plugin"]

and name the app in the settings of pytest: `vector2_app = "main:app"`, or a
function that makes it. Only this file imports pytest."""

import importlib

import pytest

from vector2.testing._blocking import Blocking
from vector2.testing._client import Client


def pytest_addoption(parser):
    parser.addini("vector2_app", "the app, or a function that makes it: module:name", default="app:app")


@pytest.fixture
def app(pytestconfig):
    """The app of `vector2_app`. Give a fixture of the same name to change it."""
    module, _, name = pytestconfig.getini("vector2_app").partition(":")
    return getattr(importlib.import_module(module), name or "app")


@pytest.fixture
def client(app):
    """A client of the app, for tests that are not `async`. It starts each test
    with empty SQLite files."""
    with Blocking(Client(app)) as client:
        yield client
