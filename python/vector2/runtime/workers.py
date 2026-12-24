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
    tcp: int | None = None  # the listening socket for HTTP/1.1 and HTTP/2
    rate_fds: tuple[int, ...] = ()

    def ready(self) -> None:
        """Tells the supervisor that this worker serves."""
        os.kill(os.getppid(), _supervisor.READY)


def own_seat() -> Seat | None:
    """The seat that a supervisor gave to this process, or None."""
    # Taken out, so that programs started by the app do not see it.
    value = os.environ.pop(_supervisor.SEAT, None)
    if value is None:
        return None
    fd, tcp, index, count, supervisor = map(int, value.split(","))
    # Without a supervisor a worker would hold the port for ever.
    _native.end_with_parent()
    if os.getppid() != supervisor:
        sys.exit("the supervisor of this worker is gone")
    rates = os.environ.pop(_supervisor.RATE_FDS, "")
    rate_fds = tuple(map(int, rates.split(","))) if rates else ()
    for each in (fd, tcp, *rate_fds):
        if each >= 0:
            os.set_inheritable(each, False)
    return Seat(fd, index, count, tcp if tcp >= 0 else None, rate_fds)


def supervise(address: str, host: str, count: int, *, tcp: bool = False, caller_rates: bool = False) -> NoReturn:
    """Opens the port, also for TCP when `tcp` is set, and turns this process into the supervisor."""
    if osfs.WINDOWS:
        raise StartupError("Several workers need Linux, because they share one UDP port. "
                           "Set workers = 1 for Windows, or run on Linux with WSL.")
    if not sys.orig_argv[1:]:
        raise StartupError("run(workers=...) needs a program file, not an interactive session")
    port, fds, tcp_fds = _open_port(address, count, tcp)
    rate_fds = []
    try:
        if caller_rates:
            rate_fds = _native.open_route_rates()
        for fd in (*fds, *tcp_fds, *rate_fds):
            os.set_inheritable(fd, True)
        _start_supervisor(f"https://{host}:{port}", fds, tcp_fds, rate_fds)
    finally:
        for fd in (*fds, *tcp_fds, *rate_fds):
            os.close(fd)


def _open_port(address: str, count: int, tcp: bool) -> tuple[int, list[int], list[int]]:
    """The port, the UDP sockets and the TCP sockets, one of each for every worker."""
    name, _, wanted = address.rpartition(":")
    for left in reversed(range(8)):
        fds = _native.open_group(address, count)
        with socket.socket(fileno=os.dup(fds[0])) as first:
            port = first.getsockname()[1]
        if not tcp:
            return port, fds, []
        try:
            return port, fds, _native.open_tcp_group(f"{name}:{port}", count)
        except OSError:
            for fd in fds:
                os.close(fd)
            # With port 0 the system picks a UDP port, which TCP may already use: try another one.
            if wanted != "0" or not left:
                raise
    raise AssertionError("not reached")


def supervise_jobs(count: int) -> NoReturn:
    """Run the existing process supervisor with jobs-only worker seats."""
    if not sys.orig_argv[1:]:
        raise StartupError("vector jobs run --workers needs a command-line process")
    _start_supervisor("", [-1] * count)


def _start_supervisor(address: str, fds: list[int], tcp: list[int] | None = None,
                      rate_fds: list[int] | None = None) -> NoReturn:
    if osfs.WINDOWS:
        raise StartupError("Several workers need Linux. Run one worker on Windows.")
    sys.stdout.flush()
    sys.stderr.flush()
    # Nothing of the app is left after this. Isolated and without `site`, it
    # needs a few megabytes and cannot pick up a wrong module.
    command = [sys.executable, "-I", "-S", _supervisor.__file__]
    numbers = [",".join(map(str, each)) for each in (fds, tcp or [-1] * len(fds), rate_fds or [])]
    os.execv(sys.executable, [*command, address, *numbers, *sys.orig_argv])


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
