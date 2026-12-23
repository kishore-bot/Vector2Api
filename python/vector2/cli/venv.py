"""Gives a new project its own `.venv` with Vector2API in it, without network."""

import subprocess
import sys
import tempfile
import zipfile
from importlib.metadata import PackageNotFoundError, distribution
from pathlib import Path

from vector2.core.errors import CliError


def venv_python(root: Path, platform: str = sys.platform) -> Path:
    """The Python inside `root/.venv`: Scripts\\python.exe on Windows, bin/python elsewhere."""
    if platform == "win32":
        return root / ".venv" / "Scripts" / "python.exe"
    return root / ".venv" / "bin" / "python"


def make_venv(root: Path) -> Path:
    """Creates `root/.venv` and returns the path of its Python."""
    python = venv_python(root)
    _run([sys.executable, "-I", "-m", "venv", str(root / ".venv")])
    with tempfile.TemporaryDirectory() as folder:
        wheels = [_pack(Path(folder))]
        # The event loop of `[server] loop`. Without it the app runs on asyncio.
        if (loop := _pack_installed("uvloop", Path(folder))) is not None:
            wheels.append(loop)
        options = ["--isolated", "--disable-pip-version-check", "--no-index", "--no-deps"]
        _run([str(python), "-I", "-m", "pip", "install", "--quiet", *options, *map(str, wheels)])
    return python


def _pack(folder: Path) -> Path:
    """A wheel of the Vector2API that is running now. A real install can be
    upgraded and removed later, plain copied files could not."""
    try:
        package = distribution("vector2api")
    except PackageNotFoundError as error:
        raise CliError("Vector2API is not installed here, so it cannot be copied") from error
    info = f"vector2api-{package.version}.dist-info"
    entries = {
        f"{info}/{name}": text.encode()
        for name in ("METADATA", "WHEEL", "entry_points.txt")
        if (text := package.read_text(name))
    }
    source = Path(__file__).parent.parent
    for file in sorted(source.rglob("*")):
        if file.is_file() and "__pycache__" not in file.parts:
            entries[f"vector2/{file.relative_to(source).as_posix()}"] = file.read_bytes()
    entries[f"{info}/RECORD"] = "".join(f"{n},,\n" for n in [*entries, f"{info}/RECORD"]).encode()
    tag = next(
        line.removeprefix("Tag: ")
        for line in (package.read_text("WHEEL") or "").splitlines()
        if line.startswith("Tag: ")
    )
    wheel = folder / f"vector2api-{package.version}-{tag}.whl"
    with zipfile.ZipFile(wheel, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, data in entries.items():
            archive.writestr(name, data)
    return wheel


def _pack_installed(name: str, folder: Path) -> Path | None:
    """A wheel of an installed dependency, made from the files its RECORD
    lists. None when it is not installed here."""
    try:
        package = distribution(name)
    except PackageNotFoundError:
        return None
    files = [file for file in package.files or () if "__pycache__" not in file.parts and ".." not in file.parts]
    info = next((file.parts[0] for file in files if file.parts[0].endswith(".dist-info")), None)
    if info is None:
        return None
    skipped = {f"{info}/{name}" for name in ("RECORD", "INSTALLER", "REQUESTED", "direct_url.json", "uv_cache.json")}
    entries = {file.as_posix(): file.locate().read_bytes() for file in files if file.as_posix() not in skipped}
    entries[f"{info}/RECORD"] = "".join(f"{n},,\n" for n in [*entries, f"{info}/RECORD"]).encode()
    tag = next(
        (line.removeprefix("Tag: ") for line in (package.read_text("WHEEL") or "").splitlines()
         if line.startswith("Tag: ")),
        None,
    )
    if tag is None:
        return None
    wheel = folder / f"{info.removesuffix('.dist-info')}-{tag}.whl"
    with zipfile.ZipFile(wheel, "w", zipfile.ZIP_DEFLATED) as archive:
        for entry, data in entries.items():
            archive.writestr(entry, data)
    return wheel


def _run(command: list[str]) -> None:
    try:
        done = subprocess.run(command, capture_output=True, text=True)
    except OSError as error:
        raise CliError(f"cannot run {command[0]}: {error.strerror}") from error
    if done.returncode:
        lines = (done.stderr or done.stdout).strip().splitlines()
        raise CliError(f"cannot make .venv: {lines[-1] if lines else 'no message'}")
