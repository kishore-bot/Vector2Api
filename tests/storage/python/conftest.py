"""Test set-up for the storage declarations. In a checkout, the folder of the module
is added to the path of `vector2`, as its wheel will have it. Nothing here starts the
engine or calls a provider."""

import importlib.util
import pathlib

import vector2

_ROOT = pathlib.Path(__file__).resolve().parents[3]
_STORAGE = str(_ROOT / "modules" / "storage" / "core" / "python" / "vector2")
if importlib.util.find_spec("vector2.storage") is None and _STORAGE not in vector2.__path__:
    vector2.__path__.append(_STORAGE)
