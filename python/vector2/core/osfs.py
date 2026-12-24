"""Platform helpers for file links, process groups, signals and event loops.

The event loop is uvloop on Linux and macOS, asyncio when it cannot be used.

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
# The event loop: "uvloop" (the default) or "asyncio". Overrides [server] loop.
LOOP_VARIABLE = "VECTOR_LOOP"
LOOPS = ("uvloop", "asyncio")
UVLOOP_PLATFORM = sys.platform in ("linux", "darwin")
_told = False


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


def inherit(handles: list[int]) -> dict:
    """Popen options that give a child these open handles (sockets or pipes, not
    C runtime fds). Linux passes the descriptors; Windows marks the handles
    inheritable and lists them, so nothing else leaks to the child."""
    if not WINDOWS:
        return {"pass_fds": handles}
    for handle in handles:
        os.set_handle_inheritable(handle, True)
    startup = subprocess.STARTUPINFO()
    startup.lpAttributeList = {"handle_list": list(handles)}
    return {"startupinfo": startup}


def kill_tree(process: subprocess.Popen) -> None:
    """Windows only: ends the process and every process it started. A venv's
    python.exe starts the real Python, so killing one PID is not enough."""
    subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)


async def wake_for_signals(seconds: float = 0.2) -> None:
    """Windows only: a Selector loop sleeps in select() and does not wake for Ctrl+C,
    so the signal handler would wait for the next network event. A short timer
    lets the handler run within `seconds`."""
    while True:
        await asyncio.sleep(seconds)


def selector_loop_factory(wanted: str = "uvloop"):
    """Loop factory for asyncio.run. `wanted` is `[server] loop`; the
    VECTOR_LOOP variable, when set, wins over it.

    "uvloop" gives uvloop's loop on Linux and macOS when uvloop imports. When it
    cannot, one line on stderr says why, and asyncio runs instead. "asyncio"
    gives the default loop. Windows always gets a SelectorEventLoop."""
    choice = os.environ.get(LOOP_VARIABLE) or wanted
    if choice not in LOOPS:
        raise StartupError(f"Set {LOOP_VARIABLE} or [server] loop to uvloop or asyncio, not {choice!r}.")
    if WINDOWS:
        return asyncio.SelectorEventLoop
    if choice == "asyncio":
        return None
    if not UVLOOP_PLATFORM:
        _fall_back(f"uvloop does not run on {sys.platform}")
        return None
    try:
        import uvloop  # loads only when a loop is chosen
    except ImportError as error:
        _fall_back(f"uvloop cannot be imported ({error})")
        return None
    return uvloop.new_event_loop


def _fall_back(reason: str) -> None:
    """Says once per process why the asyncio loop runs instead of uvloop."""
    global _told
    if not _told:
        _told = True
        print(f"vector2: {reason}; using the asyncio event loop.", file=sys.stderr, flush=True)


def check_selector_loop(loop: asyncio.AbstractEventLoop) -> None:
    """Vector2API watches its engine with add_reader, which Windows' Proactor loop lacks."""
    if WINDOWS and not isinstance(loop, asyncio.SelectorEventLoop):
        raise StartupError(
            "On Windows, Vector2API needs a SelectorEventLoop. Run it with "
            "asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop)."
        )
