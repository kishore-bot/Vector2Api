"""Test set-up for `vector2.rag`: async tests run in their own loop, and in a
checkout the folders of the modules are added to the path of `vector2`."""

import asyncio
import importlib.util
import inspect
import pathlib
import sys

import pytest
import vector2

_ROOT = pathlib.Path(__file__).resolve().parents[3]
for _name, _folder in (("rag", "ai/rag"), ("ai", "ai/gateway")):
    _path = str(_ROOT / "modules" / _folder / "python" / "vector2")
    if importlib.util.find_spec(f"vector2.{_name}") is None and _path not in vector2.__path__:
        vector2.__path__.append(_path)


@pytest.hookimpl(tryfirst=True)
def pytest_pyfunc_call(pyfuncitem):
    if not inspect.iscoroutinefunction(pyfuncitem.obj):
        return None
    kwargs = {name: pyfuncitem.funcargs[name] for name in pyfuncitem._fixtureinfo.argnames}
    factory = asyncio.SelectorEventLoop if sys.platform == "win32" else None
    asyncio.run(pyfuncitem.obj(**kwargs), loop_factory=factory)
    return True
