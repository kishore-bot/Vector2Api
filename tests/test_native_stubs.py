"""python/vector2/_native.pyi must describe the built extension module exactly.

The stub names every public function and class, and the parameter names of each
function and class constructor that has a text signature. A new or renamed
native name fails here until the stub is updated.
"""

import ast
import inspect
from pathlib import Path

import vector2._native as native
from vector2 import __file__ as package_file

STUB = Path(package_file).with_name("_native.pyi")


def _tree() -> ast.Module:
    return ast.parse(STUB.read_text(encoding="utf-8"), filename=str(STUB))


def _top_level(tree: ast.Module) -> dict[str, ast.AST]:
    return {node.name: node for node in tree.body if isinstance(node, (ast.FunctionDef, ast.ClassDef))}


def _params(node: ast.FunctionDef) -> list[str]:
    args = node.args
    return [a.arg for a in (*args.posonlyargs, *args.args, *args.kwonlyargs)]


def test_the_stub_names_every_public_name_of_the_module():
    stubbed = set(_top_level(_tree()))
    public = {name for name in dir(native) if not name.startswith("_")}
    assert stubbed == public, f"only in stub: {stubbed - public}; only in module: {public - stubbed}"


def test_function_parameters_match_the_module():
    checked = 0
    for name, node in _top_level(_tree()).items():
        if not isinstance(node, ast.FunctionDef):
            continue
        try:
            expected = list(inspect.signature(getattr(native, name)).parameters)
        except (TypeError, ValueError):
            continue  # the module gives no text signature for this one
        assert _params(node) == expected, name
        checked += 1
    assert checked >= 15  # guards against the test silently checking nothing


def test_class_constructors_match_the_module():
    checked = 0
    for name, node in _top_level(_tree()).items():
        if not isinstance(node, ast.ClassDef):
            continue
        cls = getattr(native, name)
        assert isinstance(cls, type), name
        init = next((n for n in node.body if isinstance(n, ast.FunctionDef) and n.name == "__init__"), None)
        if init is None:
            continue
        try:
            expected = list(inspect.signature(cls).parameters)
        except (TypeError, ValueError):
            continue  # Reader: its signature is not a text signature
        assert _params(init)[1:] == expected, name  # drop `self`
        checked += 1
    assert checked >= 5
