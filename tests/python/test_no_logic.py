"""The rule that Python holds no request logic. Read from the source, so it
holds for every change: the package imports only `vector2`, `uvloop` and the
standard library, and every function outside `_loop.py`, `_scopes.py`, `_flows.py`, `_state.py`, `_remote.py`, `_rights.py`, `_session.py`, `_upload.py` and `_logs.py`
(and `_forward.py`, which runs only at the start) only
declares (no branches, no loops, no `await`, no `async def`)."""

import ast
import sys
from pathlib import Path

import vector2

PACKAGE = Path(vector2.__file__).parent
GLUE = {"_loop.py", "_logs.py", "_scopes.py", "_flows.py", "_remote.py", "_rights.py", "_session.py", "_state.py", "_upload.py",
        "_late.py"}
# Read once at the start, before any request: it looks at the app's own functions.
GLUE |= {"_at_start.py", "_forward.py"}
# Our own event loop: the start, the end and the errors of a connection of asyncio.
GLUE |= {"_event_loop.py"}
# Run by `vector2 check` only: it reads the source of the app, as `_at_start.py` does.
GLUE |= {"_costs.py"}
# `annotationlib` is there since Python 3.14; `_hints.py` asks for the version first.
ALLOWED_IMPORTS = {"vector2", "uvloop", "annotationlib"} | set(sys.stdlib_module_names)
# A declaration may build small values, but never decide anything at run time.
FORBIDDEN = (
    ast.If, ast.For, ast.While, ast.Try, ast.With, ast.AsyncFor, ast.AsyncWith,
    ast.Await, ast.Yield, ast.YieldFrom, ast.Raise, ast.Match, ast.comprehension,
)


def _files():
    return sorted(PACKAGE.glob("*.py"))


def _tree(path: Path) -> ast.Module:
    return ast.parse(path.read_text(encoding="utf-8"), filename=str(path))


def test_package_files_are_found():
    names = {path.name for path in _files()}
    assert {"__init__.py", "declare.py", "errors.py", "fields.py", "_loop.py", "_logs.py"} <= names


def test_imports_are_only_vector2_uvloop_and_the_standard_library():
    for path in _files():
        for node in ast.walk(_tree(path)):
            if isinstance(node, ast.Import):
                modules = [alias.name for alias in node.names]
            elif isinstance(node, ast.ImportFrom):
                if node.level:  # relative import, inside the package
                    continue
                modules = [node.module or ""]
            else:
                continue
            for module in modules:
                top = module.split(".")[0]
                assert top in ALLOWED_IMPORTS, f"{path.name} imports {module}"


def test_uvloop_is_imported_only_by_the_loop_glue():
    for path in _files():
        text = path.read_text(encoding="utf-8")
        if "import uvloop" in text:
            assert path.name == "_loop.py", path.name


def test_functions_outside_the_glue_only_declare():
    for path in _files():
        if path.name in GLUE:
            continue
        for function in ast.walk(_tree(path)):
            if not isinstance(function, (ast.FunctionDef, ast.AsyncFunctionDef)):
                continue
            where = f"{path.name}:{function.lineno} {function.name}"
            assert not isinstance(function, ast.AsyncFunctionDef), f"{where} is async"
            for node in ast.walk(function):
                if node is function:
                    continue
                assert not isinstance(node, FORBIDDEN), f"{where} has {type(node).__name__}"


def test_glue_is_the_only_place_with_await():
    for path in _files():
        if path.name in GLUE:
            continue
        for node in ast.walk(_tree(path)):
            assert not isinstance(node, (ast.Await, ast.AsyncFunctionDef)), f"{path.name}:{node.lineno}"


def test_every_public_name_is_importable():
    for name in vector2.__all__:
        assert hasattr(vector2, name), name
