"""Test set-up for the db module. With the installed wheel, `vector2.db` is already there.
In a checkout, the folder of the module is added to the path of `vector2` (as its wheel
will have it). Nothing here starts the engine; the tests trace plans and compare them with
the expected tuples."""

import importlib.util
import pathlib

import vector2

_ROOT = pathlib.Path(__file__).resolve().parents[3]
_DB = str(_ROOT / "modules" / "db" / "core" / "python" / "vector2")
if importlib.util.find_spec("vector2.db") is None and _DB not in vector2.__path__:
    vector2.__path__.append(_DB)
