"""Run the local release gate for a trusted project."""

import argparse
from contextlib import contextmanager
import json
import math
import os
from pathlib import Path
import re
import selectors
import ssl
import subprocess
import sys
from tempfile import NamedTemporaryFile, TemporaryDirectory
from time import monotonic

from vector2.core import osfs
from vector2.api.openapi import openapi
from vector2.devtools.mcp import project as mcp_project
from vector2.devtools.checks import security
from vector2.devtools.checks.check import check_unit
from vector2.api.load import folder_of, load_app
from vector2.cli.release_contracts import check_migrations, require_compatible
from vector2.cli.release_deps import artifact_inventory
from vector2.cli.wheel import inspect_wheel
from vector2.config.settings import FLAVOR_VARIABLE
from vector2.core.errors import CliError, VectorError


def _percent(value: str) -> float:
    percent = float(value)
    if not math.isfinite(percent) or not 0 < percent <= 100:
        raise argparse.ArgumentTypeError("Choose a positive coverage percentage up to 100.")
    return percent


def _digest(value: str) -> str:
    if re.fullmatch(r"[0-9a-f]{64}", value) is None:
        raise argparse.ArgumentTypeError("Use the exact lowercase migration SHA-256.")
    return value


def register(subparsers) -> None:
    """Add the release gate to the CLI."""
    release = subparsers.add_parser("release", help="Verify a local release and produce its SBOM")
    check = release.add_subparsers(dest="action", required=True).add_parser("check", allow_abbrev=False)
    check.add_argument("--app", default="app.py", help="trusted application module or path")
    check.add_argument("--native-root", type=Path, required=True, help="Rust/C/C++ source checkout")
    check.add_argument("--previous-api", type=Path, required=True, help="published Vector OpenAPI JSON")
    check.add_argument("--wheel", type=Path, required=True, help="audited Linux wheel from the first build")
    check.add_argument("--rebuilt-wheel", type=Path, required=True, help="wheel from the independent rebuild")
    check.add_argument("--min-coverage", type=_percent, required=True, help="required branch coverage percentage")
    check.add_argument("--approve-migration", type=_digest, action="append", default=[], metavar="SHA256")
    check.add_argument("--licenses", type=Path, help="reviewed exact PURL to SPDX license mapping in JSON")
    check.add_argument("--allow-license", action="append", default=[], metavar="PURL",
                       help="permit one reviewed locked component's license")
    check.add_argument("--sbom", type=Path, required=True, help="new CycloneDX JSON output path")


def _json_file(path: Path, limit: int) -> dict:
    with path.open("rb") as document:
        data = document.read(limit + 1)
    if len(data) > limit:
        raise CliError("Use an input within the release evidence size limit.")
    result = json.loads(data)
    if not isinstance(result, dict):
        raise CliError("Use a JSON object for release evidence.")
    return result


def _run(cwd: Path, argv: list[str], *, fix: str, timeout: int = 120,
         env: dict[str, str] | None = None, capture: bool = False) -> bytes:
    try:
        process = subprocess.Popen(argv, cwd=cwd, env=env, start_new_session=True,
                                   stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                   stdout=subprocess.PIPE if capture else subprocess.DEVNULL)
    except OSError:
        raise CliError(fix) from None
    deadline = monotonic() + timeout
    try:
        output = _capture(process.stdout, deadline) if capture else b""
        if process.wait(timeout=max(0, deadline - monotonic())) != 0:
            raise CliError(fix)
        return output
    except (OSError, TimeoutError, subprocess.TimeoutExpired):
        raise CliError(fix) from None
    finally:
        if process.returncode is None:
            try:
                osfs.kill_group(process)
            except ProcessLookupError:
                pass
            try:
                process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                raise CliError(fix) from None
        if process.stdout is not None:
            process.stdout.close()


def _capture(stream, deadline: float) -> bytes:
    output = bytearray()
    with selectors.DefaultSelector() as reader:
        reader.register(stream, selectors.EVENT_READ)
        while remaining := max(0, deadline - monotonic()):
            if not reader.select(remaining):
                break
            block = os.read(stream.fileno(), 64 * 1024)
            if not block:
                return bytes(output)
            if len(output) + len(block) > 32 * 1024 * 1024:
                raise CliError("Reduce Cargo metadata to the release size limit.")
            output.extend(block)
    raise TimeoutError


@contextmanager
def _release_flavor():
    original = os.environ.get(FLAVOR_VARIABLE)
    os.environ[FLAVOR_VARIABLE] = "release"
    try:
        yield
    finally:
        if original is None:
            os.environ.pop(FLAVOR_VARIABLE, None)
        else:
            os.environ[FLAVOR_VARIABLE] = original


def _architecture(root: Path, target: str):
    architecture = mcp_project.inspect_project(root)["architecture"]
    if not architecture["ok"]:
        raise CliError("Resolve cycles, unit boundary violations and incomplete project inspection.")
    try:
        with _release_flavor():
            app = load_app(target)
    except (CliError, VectorError, ImportError, SyntaxError, TypeError, ValueError):
        raise CliError("Load the app in release mode and resolve configuration, wiring or type errors.") from None
    return app


def _quality(root: Path, app) -> None:
    _run(root, ["ruff", "format", "--check", "--no-cache"], fix="Format the project with ruff format.")
    _run(root, ["ruff", "check", "--no-cache"], fix="Resolve Ruff lint findings.")
    _run(root, ["ty", "check", "--python", sys.executable], fix="Resolve ty type errors in the release environment.")
    if any(check_unit(unit) for unit in app._graph.units):
        raise CliError("Keep per-request values out of shared unit instances.")


def _security(target: str, app) -> None:
    if security.scan_project(target) or list(security.check_access(app, target)):
        raise CliError("Resolve the offline vector check findings and scan the project again.")
    if app._config.flavor != "release" or app._tokens:
        raise CliError("Compile release settings with real caller authentication when required.")
    settings = app._config.server
    if not settings.cert or not settings.key:
        raise CliError("Configure the release TLS certificate and private key.")
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.minimum_version = ssl.TLSVersion.TLSv1_3
    try:
        tls.load_cert_chain(app._config.folder / settings.cert, app._config.folder / settings.key, password=b"")
    except (OSError, ValueError):
        raise CliError("Configure a readable release TLS certificate and matching private key.") from None


def _dependencies(root: Path, native: Path, args) -> dict:
    _run(root, ["uv", "lock", "--check", "--offline"], fix="Restore the release project's current uv.lock.")
    metadata = _run(native, ["cargo", "metadata", "--locked", "--offline", "--all-features", "--format-version", "1"],
                    fix="Restore Cargo.lock and populate the offline source cache.", capture=True)
    reviewed = _json_file(args.licenses, 1024 * 1024) if args.licenses else {}
    return artifact_inventory(root / "uv.lock", json.loads(metadata), licenses=reviewed,
                              exceptions=set(args.allow_license))


def _tests(root: Path, directory: Path, floor: float) -> None:
    env = dict(os.environ, COVERAGE_FILE=str(directory / ".coverage"), PYTHONDONTWRITEBYTECODE="1")
    command = [sys.executable, "-m", "coverage"]
    _run(root, [*command, "run", "--rcfile=/dev/null", "--branch", f"--source={root}",
                "--omit=*/tests/*,*/.venv/*", "-m", "pytest", "-q", "-W", "error"],
         fix="Run the required pytest suites with warnings treated as errors.", env=env, timeout=600)
    _run(root, [*command, "report", "--rcfile=/dev/null", f"--fail-under={floor:g}"],
         fix="Add tests until branch coverage reaches the configured threshold.", env=env)


def _native(root: Path, directory: Path) -> None:
    _run(root, ["cargo", "fmt", "--all", "--check"], fix="Format the native Rust workspace.")
    _run(root, ["cargo", "clippy", "--workspace", "--all-targets", "--locked", "--offline", "--",
                "-D", "warnings", "-D", "clippy::undocumented_unsafe_blocks", "-D", "clippy::missing_safety_doc"],
         fix="Resolve compiler warnings and document the native unsafe boundaries.", timeout=600)
    _run(root, ["cargo", "test", "--workspace", "--locked", "--offline"],
         fix="Run the required Rust tests and resolve every failure.", timeout=600)
    _run(root, ["bash", "native/tests/sanitize.sh", str(directory / "sanitize")],
         fix="Run the C and C++ sanitizer driver and resolve every finding.", timeout=300)


def _package(wheel: Path, rebuilt: Path) -> None:
    if wheel.samefile(rebuilt):
        raise CliError("Supply wheels from two independent builds.")
    if inspect_wheel(wheel) != inspect_wheel(rebuilt):
        raise CliError("Rebuild from the same source and toolchain until the wheel checksums match.")


def _write_sbom(path: Path, bom: dict) -> None:
    temporary = None
    try:
        with NamedTemporaryFile(mode="w", encoding="utf-8", newline="\n", dir=path.parent, delete=False) as result:
            temporary = Path(result.name)
            json.dump(bom, result, indent=2, sort_keys=True)
            result.write("\n")
        os.link(temporary, path)
    except OSError:
        raise CliError("Choose a new writable destination for the SBOM.") from None
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def command(args: argparse.Namespace) -> int:
    """Check each release area and emit a deterministic SBOM on success."""
    target = args.app
    root = folder_of(target).resolve()
    native = args.native_root.resolve()
    with TemporaryDirectory(prefix="vector-release-") as work:
        directory = Path(work)
        try:
            app = _architecture(root, target)
        except CliError as error:
            print(f"architecture FAIL — {error}")
            return 1
        except (OSError, ValueError, RecursionError):
            print("architecture FAIL — Check the project tree and app declarations.")
            return 1
        print("architecture OK")
        checks = (
            ("quality", lambda: _quality(root, app)),
            ("security", lambda: _security(target, app)),
            ("database", lambda: check_migrations(root, set(args.approve_migration))),
            ("api", lambda: require_compatible(args.previous_api, openapi(app))),
            ("tests", lambda: _tests(root, directory, args.min_coverage)),
            ("native", lambda: _native(native, directory)),
            ("package", lambda: _package(args.wheel, args.rebuilt_wheel)),
        )
        failed = False
        for area, check in checks:
            try:
                check()
            except CliError as error:
                print(f"{area} FAIL — {error}")
                failed = True
            except (OSError, ValueError, RecursionError):
                print(f"{area} FAIL — Check release input files and settings.")
                failed = True
            else:
                print(f"{area} OK")
        try:
            bom = _dependencies(root, native, args)
        except CliError as error:
            print(f"dependencies FAIL — {error}")
            return 1
        except (OSError, ValueError, RecursionError):
            print("dependencies FAIL — Restore valid offline lockfiles and license evidence.")
            return 1
        print("dependencies OK")
        if failed:
            return 1
        _write_sbom(args.sbom, bom)
        print("SBOM written")
        return 0
