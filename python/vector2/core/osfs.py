"""Platform helpers for file links, process groups, signals and event loops.

Linux keeps its exact behavior. Windows has no directory file descriptors,
`O_NOFOLLOW`, `fcntl` or process groups, so callers either use these helpers
or refuse to run the feature there (fail closed).
"""

import asyncio
import contextlib
import os
import signal
import stat
import subprocess
import sys
from pathlib import Path

from vector2.core.errors import StartupError

WINDOWS = sys.platform == "win32"
SIGKILL = getattr(signal, "SIGKILL", signal.SIGTERM)  # Windows has no SIGKILL; terminate() is the kill.
FILE_ATTRIBUTE_REPARSE_POINT = getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0x400)


def is_link(info: os.stat_result) -> bool:
    """True for symlinks, junctions and other reparse points (Windows)."""
    if stat.S_ISLNK(info.st_mode):
        return True
    return bool(getattr(info, "st_file_attributes", 0) & FILE_ATTRIBUTE_REPARSE_POINT)


def refuse_link(path: Path) -> os.stat_result:
    """Return lstat of `path`, or raise OSError if it is a link or reparse point."""
    info = os.lstat(path)
    if is_link(info):
        raise OSError("Links and reparse points are not allowed here.")
    return info


def kill_group(process: subprocess.Popen, sig: int = SIGKILL) -> None:
    """Kill the process group on Linux. On Windows only the process can be killed."""
    if not WINDOWS:
        os.killpg(process.pid, sig)
        return
    with contextlib.suppress(OSError):
        process.kill()


def selector_loop_factory():
    """Loop factory for asyncio.run: a SelectorEventLoop on Windows, the default elsewhere."""
    return asyncio.SelectorEventLoop if WINDOWS else None


def check_selector_loop(loop: asyncio.AbstractEventLoop) -> None:
    """Vector2 watches its engine with add_reader, which Windows' Proactor loop lacks."""
    if WINDOWS and not isinstance(loop, asyncio.SelectorEventLoop):
        raise StartupError(
            "On Windows, Vector2 needs a SelectorEventLoop. Run it with "
            "asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop)."
        )
