"""Keeps one worker process per seat alive.

Runs as a program of its own, `python runtime/supervisor.py ADDRESS UDP TCP RATES COMMAND...`,
which takes the place of the process that called `App.run(workers=n)`. So the
supervisor holds no copy of the app, and it imports nothing but these modules.

Each worker runs COMMAND, reaches `App.run` again and finds its seat in the
environment.
"""

import os
import signal
import sys
import time

# For a worker: "UDP socket,TCP socket,index,count,pid of the supervisor". -1: no such socket.
SEAT = "VECTOR2_SEAT"
RATE_FDS = "VECTOR2_RATE_FDS"
# A worker sends this when it serves. Such signals queue up, none gets lost.
READY = getattr(signal, "SIGRTMIN", signal.SIGINT)  # Linux only; Windows never supervises
# To the workers. They get SIGTERM from others too, for example from systemd,
# so a repeated SIGTERM must not cut off requests.
DRAIN, CUT_OFF, KILL = signal.SIGTERM, getattr(signal, "SIGQUIT", signal.SIGTERM), getattr(signal, "SIGKILL", signal.SIGTERM)

# A worker that lived this long was healthy and is replaced at once. The others
# wait longer and longer, up to the longest pause.
HEALTHY = 10.0
LONGEST_PAUSE = 5.0

STOPS = {signal.SIGTERM, signal.SIGINT}
WAKE_UPS = {*STOPS, getattr(signal, "SIGCHLD", signal.SIGINT), READY}


class Worker:
    def __init__(self, index: int, fd: int, tcp: int = -1, *, rates: tuple[int, ...] = ()):
        self.index = index
        self.fd = fd
        self.tcp = tcp
        self.rates = rates
        # The program before this one had to leave the sockets open for us.
        self.inheritable(False)
        self.pid = 0  # 0 means: not running
        self.was_ready = False
        self.started = 0.0
        self.pause = 0.0
        self.start_at = 0.0

    def inheritable(self, value: bool) -> None:
        for fd in (self.fd, self.tcp):
            if fd >= 0:
                os.set_inheritable(fd, value)

    def close_tcp(self) -> None:
        """New connections are refused once the worker has closed its copy too."""
        if self.tcp >= 0:
            os.close(self.tcp)
            self.tcp = -1

    def start(self, command: list[str], count: int) -> None:
        seat = f"{self.fd},{self.tcp},{self.index},{count},{os.getpid()}"
        # The worker gets its own sockets and not those of the others.
        self.inheritable(True)
        for fd in self.rates:
            os.set_inheritable(fd, True)
        try:
            self.pid = os.posix_spawn(
                sys.executable,
                command,
                {**os.environ, SEAT: seat, RATE_FDS: ",".join(map(str, self.rates))},
                setsigmask=(),
            )
        finally:
            self.inheritable(False)
            for fd in self.rates:
                os.set_inheritable(fd, False)
        self.started = time.monotonic()

    def ended(self) -> int | None:
        """The exit code, once the worker has ended. Negative for a signal."""
        if not self.pid:
            return None
        pid, status = os.waitpid(self.pid, os.WNOHANG)
        if not pid:
            return None
        self.pid = 0
        now = time.monotonic()
        healthy = now - self.started >= HEALTHY
        self.pause = 0.0 if healthy else min(max(self.pause * 2, 0.1), LONGEST_PAUSE)
        self.start_at = now + self.pause
        return os.waitstatus_to_exitcode(status)


class Supervisor:
    def __init__(self, address: str, fds: list[int], command: list[str], tcp: list[int] | None = None,
                 rates: tuple[int, ...] = ()):
        self.address = address
        self.command = command
        for fd in rates:
            os.set_inheritable(fd, False)
        sockets = zip(fds, tcp or [-1] * len(fds), strict=True)
        self.workers = [Worker(index, *pair, rates=rates) for index, pair in enumerate(sockets)]
        self.announced = False
        self.stops = 0
        self.exit_code = 0

    def run(self) -> int:
        # They stay blocked and are fetched below, so none can come at a bad time.
        signal.pthread_sigmask(signal.SIG_BLOCK, WAKE_UPS)
        while True:
            for worker in self.workers:
                if (code := worker.ended()) is not None:
                    self.lost(worker, code)
            if self.stops and not any(w.pid for w in self.workers):
                print("stopped", flush=True)
                return self.exit_code
            if not self.stops:
                for worker in self.workers:
                    if not worker.pid and worker.start_at <= time.monotonic():
                        worker.start(self.command, len(self.workers))
            self.handle(signal.sigtimedwait(WAKE_UPS, self.next_start()))

    def next_start(self) -> float:
        pauses = [w.start_at - time.monotonic() for w in self.workers if not w.pid]
        return 3600 if self.stops or not pauses else max(0, min(pauses))

    def handle(self, event: signal.struct_siginfo | None) -> None:
        if event is None:
            return
        if event.si_signo in STOPS:
            self.stop()
        elif event.si_signo == READY:
            for worker in self.workers:
                worker.was_ready |= worker.pid == event.si_pid
            if not self.announced and all(w.was_ready for w in self.workers):
                self.announced = True
                count = len(self.workers)
                kinds = "HTTP/3, HTTP/2 and HTTP/1.1" if self.workers[0].tcp >= 0 else "HTTP/3 only"
                message = (f"listening on {self.address} ({kinds}, {count} workers)"
                           if self.workers[0].fd >= 0 else f"running jobs ({count} workers)")
                print(message, flush=True)

    def stop(self) -> None:
        """First finish what is running, then cut it off, then kill."""
        sig = (DRAIN, CUT_OFF, KILL)[min(self.stops, 2)]
        self.stops += 1
        for worker in self.workers:
            worker.close_tcp()
            if worker.pid:
                os.kill(worker.pid, sig)

    def lost(self, worker: Worker, code: int) -> None:
        if self.stops:
            # One that was stopped while it started has cut off nothing. Ctrl+C
            # reaches the workers too.
            if code not in (0, -DRAIN, -signal.SIGINT):
                self.exit_code = 1
            return
        how = f"was killed by signal {-code}" if code < 0 else f"ended with code {code}"
        if not worker.was_ready:
            # It never worked, so a restart will not help.
            print(f"worker {worker.index} {how} before it could serve", file=sys.stderr, flush=True)
            self.exit_code = 1
            self.stop()
            return
        print(
            f"worker {worker.index} {how}, starting it again in {worker.pause:g} s",
            file=sys.stderr,
            flush=True,
        )


if __name__ == "__main__":
    _, address, fds, tcp, rates, *command = sys.argv
    sys.exit(Supervisor(address, [int(fd) for fd in fds.split(",")], command,
                        [int(fd) for fd in tcp.split(",")], tuple(map(int, rates.split(","))) if rates else ()).run())
