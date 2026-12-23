"""Which program serves `vector run`: the Python host, or `vector2-server`.

`vector2-server` is the Rust server of `vector build --native`. It has no
Python in the process. `vector run` hands the app to it only when every part
of the app runs without Python and nothing else would differ. In every other
case the Python host serves, as before. `[server] native = false` keeps the
Python host always. `vector dev` never switches.
"""

import os
import shutil
import sys
from importlib import metadata
from pathlib import Path
from typing import Any, NamedTuple

from vector2.cli.native_build import MANIFEST, build_manifest, not_native, write_manifest
from vector2.core.errors import CliError

NATIVE = "vector2-server"
PYTHON = "Python"
BIN_VARIABLE = "VECTOR2_SERVER_BIN"
NOT_INSTALLED = 'vector2-server is not installed (pip install "vector2api[native]")'
# Lines of not_native() shown before "and N more".
_SHOWN = 3


class Choice(NamedTuple):
    host: str
    reasons: list[str]
    manifest: dict | None = None


def choose(app: Any, target: str, binary: str | None, *, platform: str = sys.platform,
           binary_problem: str = NOT_INSTALLED) -> Choice:
    """The host for `app` and, for Python, why. Runs nothing and writes nothing.

    `binary` is the `vector2-server` found, or None with `binary_problem`."""
    config = app._config
    server = config.server
    if not platform.startswith("linux"):
        return Choice(PYTHON, ["vector2-server runs on Linux only"])
    if not server.native:
        return Choice(PYTHON, ["[server] native = false"])
    reasons: list[str] = []
    manifest = None
    try:
        manifest = build_manifest(app, target)
    except CliError as error:
        reasons.append(f"vector2-server cannot serve it: {error}")
    except Exception as error:  # noqa: BLE001 - a gap of the export must not stop an app that the Python host serves
        reasons.append(f"vector2-server cannot serve it: {type(error).__name__}: {error}")
    else:
        parts = not_native(manifest)
        reasons += parts[:_SHOWN]
        if len(parts) > _SHOWN:
            reasons.append(f"and {len(parts) - _SHOWN} more (vector build --native lists them)")
    # The manifest only warns about these. The Python host does them, so it serves.
    if server.workers > 1:
        reasons.append(f"[server] workers = {server.workers}, and vector2-server is one process "
                       "(the release flavor of `vector new` sets 2)")
    if config.pulse.enabled:
        reasons.append("[pulse] is on, and vector2-server records no Pulse traces")
    if config.database is not None and config.database.replicas:
        reasons.append("[database] replicas are set, and vector2-server reads from the primary only")
    # The Python host opens every provider function of the app at start, even an unused one.
    providers = [node.name for node in app._graph.providers
                 if node.kind == "function" and node.scope == "app" and not _built_in_database(node)]
    if providers:
        reasons.append(f"{', '.join(providers)} start{'s' if len(providers) == 1 else ''} in Python")
    if reasons:
        return Choice(PYTHON, reasons, manifest)
    if binary is None:
        return Choice(PYTHON, [binary_problem], manifest)
    return Choice(NATIVE, [], manifest)


def _built_in_database(node: Any) -> bool:
    """The Db that the app opens from [database], as `native_build` recognises it."""
    return getattr(node.source, "__qualname__", "").startswith("Graph._database.")


def find_binary(executable: str = sys.executable, environ: Any = os.environ) -> tuple[str | None, str]:
    """`vector2-server` next to Python (the venv of `vector2api[native]`), then on PATH, then
    in VECTOR2_SERVER_BIN. Returns the path, or None and why."""
    name = NATIVE + (".exe" if os.name == "nt" else "")
    # Not resolved: a venv's python is often a link out of the venv.
    beside = Path(executable).parent / name
    if _runnable(beside):
        if (problem := _version_problem()) is not None:
            return None, problem
        return str(beside), ""
    if found := shutil.which(NATIVE):
        return found, ""
    given = environ.get(BIN_VARIABLE)
    if given and _runnable(Path(given)):
        return given, ""
    return None, NOT_INSTALLED


def _runnable(path: Path) -> bool:
    return path.is_file() and os.access(path, os.X_OK)


def _version_problem() -> str | None:
    """The installed `vector2-server` package must be the version of `vector2api`."""
    try:
        server, ours = metadata.version("vector2-server"), metadata.version("vector2api")
    except metadata.PackageNotFoundError:
        return None
    if server != ours:
        return f"vector2-server {server} is not the version of vector2api {ours}"
    return None


def hand_over(app: Any, target: str, host: str, port: int, cert: Path, key: Path) -> None:
    """Serve with `vector2-server` when the app allows it: this process becomes it and does
    not return. Otherwise print why the Python host serves, and return."""
    binary, problem = find_binary()
    choice = choose(app, target, binary, binary_problem=problem)
    if choice.host == NATIVE:
        assert binary is not None and choice.manifest is not None
        folder = Path(os.path.abspath(app._config.folder))
        manifest = folder / MANIFEST
        try:
            # Built from the app just loaded, so it is never stale.
            write_manifest(choice.manifest, manifest)
            _say(f"vector run: {NATIVE} serves {target}, with no Python in the process")
            os.execv(binary, [binary, str(manifest), "--folder", str(folder), "--host", host,
                              "--port", str(port), "--cert", os.path.abspath(cert),
                              "--key", os.path.abspath(key)])
        except (CliError, OSError) as error:
            choice = Choice(PYTHON, [f"{NATIVE} cannot start: {error}"])
        except Exception as error:  # noqa: BLE001 - as in choose(): the Python host still serves
            choice = Choice(PYTHON, [f"{NATIVE} cannot start: {type(error).__name__}: {error}"])
    _say(f"vector run: the Python host serves {target} ({'; '.join(choice.reasons)})")


def _say(line: str) -> None:
    # Before exec as well: what is buffered is lost with the process image.
    sys.stdout.flush()
    print(line, file=sys.stderr, flush=True)
