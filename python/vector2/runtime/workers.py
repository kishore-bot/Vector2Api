"""The worker side of `App.run(workers=n)`. See `runtime/supervisor.py`."""

import os
import signal
import socket
import sys
from dataclasses import dataclass
from typing import NoReturn

from vector2.core import osfs
from vector2 import _native
from vector2.runtime import supervisor as _supervisor
from vector2.core.errors import StartupError


@dataclass(frozen=True, slots=True)
class Seat:
    """The place of this process among the workers."""

    fd: int
    index: int
    count: int

    def ready(self) -> None:
        """Tells the supervisor that this worker serves."""
        os.kill(os.getppid(), _supervisor.READY)


def own_seat() -> Seat | None:
    """The seat that a supervisor gave to this process, or None."""
    # Taken out, so that programs started by the app do not see it.
    value = os.environ.pop(_supervisor.SEAT, None)
    if value is None:
        return None
    fd, index, count, supervisor = map(int, value.split(","))
    # Without a supervisor a worker would hold the port for ever.
    _native.end_with_parent()
    if os.getppid() != supervisor:
        sys.exit("the supervisor of this worker is gone")
    if fd >= 0:
        os.set_inheritable(fd, False)
    return Seat(fd, index, count)


def supervise(address: str, host: str, count: int) -> NoReturn:
    """Opens the port and turns this process into the supervisor."""
    if osfs.WINDOWS:
        raise StartupError("Several workers need Linux, because they share one UDP port. "
                           "Set workers = 1 for Windows, or run on Linux with WSL.")
    if not sys.orig_argv[1:]:
        raise StartupError("run(workers=...) needs a program file, not an interactive session")
    fds = _native.open_group(address, count)
    for fd in fds:
        os.set_inheritable(fd, True)
    with socket.socket(fileno=os.dup(fds[0])) as first:
        port = first.getsockname()[1]
    _start_supervisor(f"https://{host}:{port}", fds)


def supervise_jobs(count: int) -> NoReturn:
    """Run the existing process supervisor with jobs-only worker seats."""
    if not sys.orig_argv[1:]:
        raise StartupError("vector jobs run --workers needs a command-line process")
    _start_supervisor("", [-1] * count)


def _start_supervisor(address: str, fds: list[int]) -> NoReturn:
    if osfs.WINDOWS:
        raise StartupError("Several workers need Linux. Run one worker on Windows.")
    sys.stdout.flush()
    sys.stderr.flush()
    # Nothing of the app is left after this. Isolated and without `site`, it
    # needs a few megabytes and cannot pick up a wrong module.
    command = [sys.executable, "-I", "-S", _supervisor.__file__]
    numbers = ",".join(map(str, fds))
    os.execv(sys.executable, [*command, address, numbers, *sys.orig_argv])


def on_signals(loop, stop) -> None:
    """SIGTERM drains, also when it comes twice. SIGQUIT cuts off."""
    stops = 0

    def to(wanted: int) -> None:
        nonlocal stops
        while stops < wanted:
            stops += 1
            stop()

    for sig, wanted in ((signal.SIGTERM, 1), (signal.SIGINT, 1), (getattr(signal, "SIGQUIT", None), 2)):
        if sig is None:
            continue
        try:
            loop.add_signal_handler(sig, to, wanted)
        except NotImplementedError:  # Windows loops cannot watch signals
            pass
