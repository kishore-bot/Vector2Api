"""Sample CPU stacks from the local Vector profiling worker."""

from collections import Counter
from itertools import islice
import os
from pathlib import Path
import re
import sys
from time import monotonic, sleep


_INTERVAL = 0.01
_MAX_SECONDS = 60
_MAX_DEPTH = 48
_MAX_STACKS = 256
_MAX_THREADS = 256
_VECTOR_ROOT = Path(__file__).resolve().parents[1]
_SYMBOL = re.compile(r"[A-Za-z_][A-Za-z_0-9]*(?:\.[A-Za-z_][A-Za-z_0-9]*)*")
_PACKAGE_DIRS = {".venv", "site-packages", "dist-packages"}
_SYNTHETIC_FRAMES = {"<GC>", "<native>"}


def _label(frame, project_root):
    filename, _, name, *_ = frame
    if filename == "~" and name in _SYNTHETIC_FRAMES:
        return name
    path = Path(filename)
    if not path.is_absolute():
        path = project_root / path
    if path.suffix == ".py" and ".." not in path.parts:
        for root in (_VECTOR_ROOT, project_root):
            if path.is_relative_to(root):
                relative = path.relative_to(root)
                if _PACKAGE_DIRS.isdisjoint(relative.parts):
                    name = name.replace(".<locals>.", ".")
                    if len(name) <= 96 and _SYMBOL.fullmatch(name):
                        return name
    return "<python>"


def _count_stacks(counts, interpreters, on_cpu, project_root):
    threads = (thread for interp in interpreters for thread in interp.threads)
    for thread in islice(threads, _MAX_THREADS):
        if not thread.status & on_cpu:
            continue
        # CPython yields the leaf first. Keep the hottest end of deep stacks.
        frames = thread.frame_info[:_MAX_DEPTH]
        stack = tuple(_label(frame, project_root) for frame in reversed(frames))
        if stack:
            if stack not in counts and len(counts) >= _MAX_STACKS - 1:
                stack = ("<other stacks>",)
            counts[stack] += 1


def prepare() -> None:
    """Import the sampler now, so attaching later is quick."""
    if sys.platform == "linux":
        try:
            import _remote_debugging  # noqa: F401
            import profiling.sampling.constants  # noqa: F401
        except ImportError:
            pass


def attach(pid: int):
    """Attach to an unreaped direct child. Returns None when sampling is unavailable."""
    if sys.platform != "linux" or type(pid) is not int or pid <= 0:
        return None
    try:
        # Check child ownership without reaping or signalling the process.
        if os.waitid(os.P_PID, pid, os.WEXITED | os.WNOHANG | os.WNOWAIT) is not None:
            return None
        from _remote_debugging import RemoteUnwinder
        from profiling.sampling.constants import PROFILING_MODE_CPU

        return RemoteUnwinder(pid, all_threads=True, mode=PROFILING_MODE_CPU, native=True)
    except (ImportError, OSError, OverflowError, RuntimeError):
        return None


def sample(pid: int, seconds: float, *, project_root: Path | None = None, unwinder=None) -> dict:
    """Sample an unreaped direct child and return sanitized stack counts and status."""
    unavailable = {"stacks": [], "status": "unavailable"}
    if not 0 < seconds <= _MAX_SECONDS:
        return unavailable
    if unwinder is None:
        unwinder = attach(pid)
    if unwinder is None:
        return unavailable
    from _remote_debugging import THREAD_STATUS_ON_CPU

    root = (project_root or Path.cwd()).resolve()
    counts = Counter()
    deadline = monotonic() + seconds
    while monotonic() < deadline:
        try:
            snapshot = unwinder.get_stack_trace()
        except ProcessLookupError:
            break
        except PermissionError:
            return unavailable
        except (MemoryError, OSError, RuntimeError, UnicodeDecodeError):
            # A running interpreter can change its stack in the middle of a read.
            pass
        else:
            _count_stacks(counts, snapshot, THREAD_STATUS_ON_CPU, root)
        remaining = deadline - monotonic()
        if remaining > 0:
            sleep(min(_INTERVAL, remaining))
    return {"stacks": counts.most_common(), "status": "ok" if counts else "no_samples"}
