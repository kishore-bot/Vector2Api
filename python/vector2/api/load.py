"""Finds the App in a file or module."""

import importlib
import importlib.util
import os
import sys
from pathlib import Path
from types import ModuleType

from vector2.api.app import App
from vector2.core.errors import CliError, StartupError


def _split(target: str) -> tuple[str, str | None]:
    """Split `target` into the file or module and the optional App name after ':'."""
    # A Windows drive such as C:\ is part of the path, not the App name.
    start = 2 if os.name == "nt" and target[1:2] == ":" and target[2:3] in ("\\", "/") else 0
    colon = target.find(":", start)
    if colon < 0:
        return target, None
    return target[:colon], target[colon + 1:]


def folder_of(target: str) -> Path:
    """Where the project is: next to the file, or here for a module."""
    file = _split(target)[0]
    return Path(file).parent if file.endswith(".py") else Path()


def load_app(target: str) -> App:
    """Load `target` (a `.py` file or a module path) and return its App."""
    target, name = _split(target)
    if target.endswith(".py"):
        return _load_file(target, name)
    return _load_module(target, name)


def _load_file(target: str, name: str | None) -> App:
    path = Path(target)
    if not path.is_file():
        raise CliError(f"no such file: {target}")
    sys.path.insert(0, str(path.parent.resolve()))
    spec = importlib.util.spec_from_file_location(path.stem, path)
    if spec is None or spec.loader is None:
        raise CliError(f"cannot load {target}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[path.stem] = module
    try:
        # Compiled from the source each time. The bytecode cache compares whole seconds and
        # the size, so an edit of the same size within one second would run the old code.
        # spec.origin is the absolute path, as tracebacks and `vector dev` expect.
        exec(compile(path.read_bytes(), spec.origin, "exec", dont_inherit=True), module.__dict__)
    except BaseException as error:
        # A half loaded module must not be found by a later import.
        del sys.modules[path.stem]
        if isinstance(error, StartupError):
            raise CliError(str(error)) from error
        raise
    return _find_app(module, target, name)


def _load_module(target: str, name: str | None) -> App:
    sys.path.insert(0, "")
    try:
        module = importlib.import_module(target)
    except StartupError as error:
        raise CliError(str(error)) from error
    except ModuleNotFoundError as error:
        if error.name and f"{target}.".startswith(f"{error.name}."):
            raise CliError(f"no such module: {target}") from error
        raise
    return _find_app(module, target, name)


def _find_app(module: ModuleType, target: str, name: str | None) -> App:
    if name is not None:
        found = getattr(module, name, None)
        if not isinstance(found, App):
            raise CliError(f"{target} has no App with the name {name}")
        return found
    apps = []
    seen = set()
    for var_name, value in vars(module).items():
        if isinstance(value, App) and id(value) not in seen:
            seen.add(id(value))
            apps.append((var_name, value))
    if not apps:
        raise CliError(f"{target} has no App")
    if len(apps) > 1:
        names = ", ".join(var_name for var_name, _ in apps)
        raise CliError(f"{target} has more than one App: {names}. Write {target}:{apps[0][0]}")
    return apps[0][1]
