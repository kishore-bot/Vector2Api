"""Explicit forkserver preload for the Linux worker benchmark."""

import gc
import importlib
import os
from pathlib import Path


def _open_fds() -> dict[str, str]:
    found = {}
    for fd in Path("/proc/self/fd").iterdir():
        try:
            found[fd.name] = os.readlink(fd)
        except FileNotFoundError:  # The descriptor used to list the directory.
            pass
    return found


def _check_threads() -> None:
    if len(os.listdir("/proc/self/task")) != 1:
        raise RuntimeError("forkserver preload requires exactly one OS thread")


_check_threads()
before = _open_fds()
frozen = os.environ["VECTOR_PERF_AF_FREEZE"] == "1"
if frozen:
    gc.disable()

# The App module registers framework definitions and native types at import.
# It opens its listeners, event loop, watchdog and providers when serving.
# Keep application code, uvloop and optional backends out of the preload.
importlib.import_module("vector2.api.app")
if _open_fds() != before:
    raise RuntimeError("forkserver preload changed the open descriptors")
_check_threads()
if frozen:
    gc.freeze()

pid = os.getpid()
