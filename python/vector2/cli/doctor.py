"""`vector doctor`: checks that this computer can run Vector2API. Changes nothing."""

import importlib
import platform
import subprocess
import sys
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True, slots=True)
class Check:
    name: str
    ok: bool
    detail: str
    fix: str = ""
    # False: the app runs without it, only slower or less comfortably.
    needed: bool = True


def check_python(version: tuple[int, int] = sys.version_info[:2]) -> Check:
    """Ok when the Python version is 3.15."""
    major, minor = version
    detail = f"{major}.{minor}"
    if version == (3, 15):
        return Check("python", True, detail)
    return Check(
        "python",
        False,
        detail,
        "Use Python 3.15, for example: uv venv --python 3.15",
    )


def check_engine(load: Callable[[], object] | None = None) -> Check:
    """Ok when the native engine imports without error."""
    try:
        load() if load else importlib.import_module("vector2._native")
    except ImportError as error:
        # The same file is blocked again after a new install, so that is no help here.
        blocked = "Application Control" in str(error)
        return Check(
            "engine",
            False,
            f"cannot load: {str(error).rstrip('.')}",
            "Windows blocks the engine because the file is not signed. Use WSL, or ask who manages this computer"
            if blocked
            else "Build the engine with maturin develop --release, or reinstall the wheel",
        )
    return Check("engine", True, "loaded")


# Windows is not a Linux system, but these commands work there. The rest needs Linux (WSL).
WINDOWS_WORKS = "new, dev, run, test, call, check, explain, config, doctor, and db or jobs with a PostgreSQL server"
WINDOWS_NEEDS_LINUX = "profile, mcp, guard, build --native (vector2-server), test --database, the AI sandbox"


def check_os(system: str | None = None) -> Check:
    """Ok on Linux. Windows is a warning: some commands work there, others need Linux."""
    if system is None:
        system = platform.system()
    if system == "Linux":
        return Check("os", True, system)
    if system == "Windows":
        return Check(
            "os",
            False,
            f"Windows, unsigned build. Works: {WINDOWS_WORKS}. Needs Linux (use WSL): {WINDOWS_NEEDS_LINUX}",
            needed=False,
        )
    return Check("os", False, system, "Use Linux. On Windows use WSL.")


def check_buffer(path: Path = Path("/proc/sys/net/core/rmem_max")) -> Check:
    """Ok when the UDP receive buffer is at least 4194304 bytes."""
    try:
        value = int(path.read_text())
    except (OSError, ValueError):
        return Check("udp buffer", True, "unknown")
    detail = str(value)
    if value >= 4194304:
        return Check("udp buffer", True, detail)
    return Check(
        "udp buffer",
        False,
        detail,
        "Run: sudo sysctl -w net.core.rmem_max=4194304",
        needed=False,
    )


def check_http3(run: Callable[[], str] | None = None) -> Check:
    """Ok when curl supports HTTP/3. `vector call` works without it."""
    fix = "Use `vector call`, or install curl with HTTP/3"
    try:
        output = (run or _curl_version)()
    except (OSError, subprocess.SubprocessError):
        return Check("curl http3", False, "curl not found", fix, needed=False)
    if "HTTP3" in output:
        return Check("curl http3", True, "supported")
    return Check("curl http3", False, "curl has no HTTP3", fix, needed=False)


def _curl_version() -> str:
    command = ["curl", "--version"]
    return subprocess.run(command, capture_output=True, text=True, timeout=10, check=True).stdout


def diagnose() -> list[Check]:
    """Run all five checks and return them in order."""
    return [
        check_python(),
        check_engine(),
        check_os(),
        # Windows has no /proc and no UDP buffer setting to read.
        check_buffer() if platform.system() != "Windows" else Check("udp buffer", True, "not checked on Windows"),
        check_http3(),
    ]


def report(checks: list[Check]) -> str:
    """One line per check, joined by newlines, no final newline."""
    lines: list[str] = []
    for check in checks:
        if check.ok:
            lines.append(f"ok    {check.name}: {check.detail}")
            continue
        line = f"{'FAIL' if check.needed else 'warn'}  {check.name}: {check.detail}"
        if check.fix:
            line = f"{line}. {check.fix}"
        lines.append(line)
    return "\n".join(lines)


def any_failed(checks: list[Check]) -> bool:
    """True if something that an app needs is not ok."""
    return any(check.needed and not check.ok for check in checks)
