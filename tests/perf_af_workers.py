"""Launch the same Test 3 Python peer with the current or experimental worker launcher."""

import argparse
import contextlib
import gc
import multiprocessing
import os
import runpy
import signal
import socket
import sys
import time
from pathlib import Path

from vector2.runtime import supervisor


HOST = "127.0.0.1"
PRELOAD = "perf_af_preload"
LAUNCHERS = ("exec", "forkserver", "forkserver-freeze")


def _build_app(peer: Path):
    from vector2 import App, Caller
    from vector2.config.settings import FILE

    source = runpy.run_path(str(peer))
    tokens = {"demo-blue": Caller("blue"), "demo-green": Caller("green")}
    return App(source["Orders"], provide=[source["Store"]()], tokens=tokens, config=peer.with_name(FILE))


def _serve_worker(listener: socket.socket, index: int, count: int, controller: int, args) -> None:
    # Check that the explicit preload ran in the forkserver. Importing it here
    # would allocate independent objects in each worker and invalidate the trial.
    preload = sys.modules.get(PRELOAD)
    frozen = args.launcher == "forkserver-freeze"
    if preload is None or preload.pid != os.getppid() or preload.frozen != frozen:
        raise RuntimeError("worker did not inherit the requested forkserver preload")
    frozen_objects = gc.get_freeze_count()
    if bool(frozen_objects) != frozen:
        raise RuntimeError("worker inherited an unexpected frozen GC generation")
    gc.enable()
    signal.pthread_sigmask(signal.SIG_SETMASK, ())

    import asyncio

    from vector2 import _native
    from vector2.core import osfs
    from vector2.runtime.workers import Seat, on_signals

    _native.end_with_parent()
    if preload.pid != os.getppid():
        raise RuntimeError("forkserver ended during worker startup")
    # The controller is a grandparent, so a parent-death signal alone cannot
    # detect its exit if the forkserver still holds a control pipe.
    controller_fd = os.pidfd_open(controller)
    try:
        listener_port = listener.getsockname()[1]
        app = _build_app(args.peer)

        async def serve() -> int:
            seat = Seat(listener.detach(), index, count)
            async with app._serve(HOST, listener_port, args.cert, args.key, seat) as server:
                loop = asyncio.get_running_loop()
                on_signals(loop, server.stop)

                def controller_ended():
                    loop.remove_reader(controller_fd)
                    server.stop()

                loop.add_reader(controller_fd, controller_ended)
                if args.report_workers:
                    print(f"worker {index} ready, pid {os.getpid()}, forkserver {preload.pid}, "
                          f"frozen objects {frozen_objects}", flush=True)
                with contextlib.suppress(ProcessLookupError):
                    signal.pidfd_send_signal(controller_fd, supervisor.READY)
                try:
                    return await server.finished()
                finally:
                    loop.remove_reader(controller_fd)

        cut_off = asyncio.run(serve(), loop_factory=osfs.selector_loop_factory(app._config.server.loop))
    finally:
        os.close(controller_fd)
    print(f"worker {index} stopped, {cut_off} requests cut off", flush=True)
    sys.exit(bool(cut_off))


class _ForkWorker(supervisor.Worker):
    def __init__(self, index, listener, context, args):
        super().__init__(index, listener.fileno())
        self.listener = listener
        self.context = context
        self.args = args
        self.process = None

    def start(self, command, count):
        process = self.context.Process(
            target=_serve_worker,
            args=(self.listener, self.index, count, os.getpid(), self.args),
        )
        # multiprocessing transfers only this seat's socket to the forkserver
        # child. The controller keeps every seat open to preserve the routing table.
        process.start()
        self.process = process
        self.pid = process.pid
        self.started = time.monotonic()

    def ended(self):
        if self.process is None or (code := self.process.exitcode) is None:
            return None
        self.process.close()
        self.process = None
        self.pid = 0
        now = time.monotonic()
        healthy = now - self.started >= supervisor.HEALTHY
        self.pause = 0.0 if healthy else min(max(self.pause * 2, 0.1), supervisor.LONGEST_PAUSE)
        self.start_at = now + self.pause
        return code


class _ForkSupervisor(supervisor.Supervisor):
    def __init__(self, address, listeners, context, args):
        super().__init__(address, [], [])
        self.workers = [_ForkWorker(index, listener, context, args) for index, listener in enumerate(listeners)]

    def next_start(self):
        # SIGCHLD goes to the forkserver. The controller polls the multiprocessing
        # exit status so the same replacement and drain loop can handle it.
        return min(0.05, super().next_start())

    def stop(self):
        sig = (supervisor.DRAIN, supervisor.CUT_OFF, supervisor.KILL)[min(self.stops, 2)]
        self.stops += 1
        for worker in self.workers:
            if worker.pid:
                with contextlib.suppress(ProcessLookupError):
                    os.kill(worker.pid, sig)

    def close(self):
        processes = [worker.process for worker in self.workers if worker.process is not None]
        for process in processes:
            process.kill()
        for process in processes:
            process.join()
            process.close()


def _launch_forkserver(args) -> int:
    from multiprocessing import forkserver

    from vector2 import _native

    # The forkserver starts a fresh Python interpreter. Make the single
    # benchmark preload module importable without importing it here.
    pythonpath = os.environ.get("PYTHONPATH")
    directory = str(Path(__file__).resolve().parent)
    os.environ["PYTHONPATH"] = os.pathsep.join((directory, pythonpath)) if pythonpath else directory
    os.environ["VECTOR_PERF_AF_FREEZE"] = str(int(args.launcher == "forkserver-freeze"))
    context = multiprocessing.get_context("forkserver")
    context.set_forkserver_preload([PRELOAD], on_error="fail")
    # Start this before Supervisor.run blocks SIGCHLD. The forkserver needs
    # its own SIGCHLD handler to publish the exit statuses of its children.
    forkserver.ensure_running()

    with contextlib.ExitStack() as sockets:
        fds = _native.open_group(f"{HOST}:{args.port}", args.workers)
        listeners = [sockets.enter_context(socket.socket(fileno=fd)) for fd in fds]
        port = listeners[0].getsockname()[1]
        controller = _ForkSupervisor(f"https://{HOST}:{port}", listeners, context, args)
        try:
            return controller.run()
        finally:
            controller.close()


def main() -> int:
    """Run the requested launcher with the supplied Test 3 Python peer."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--peer", type=Path, required=True)
    parser.add_argument("--cert", type=Path, required=True)
    parser.add_argument("--key", type=Path, required=True)
    parser.add_argument("--workers", type=int, choices=(1, 4, 8), required=True)
    parser.add_argument("--launcher", choices=LAUNCHERS, required=True)
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--report-workers", action="store_true")
    args = parser.parse_args()
    if sys.platform != "linux":
        parser.error("worker launcher benchmark requires Linux")
    if args.launcher == "exec":
        os.execv(sys.executable, [sys.executable, str(args.peer), "--addr", f"{HOST}:{args.port}",
                                 "--cert", str(args.cert), "--key", str(args.key), "--workers", str(args.workers)])
    return _launch_forkserver(args)


if __name__ == "__main__":
    sys.exit(main())
