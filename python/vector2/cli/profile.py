"""Launch an isolated local profiler worker and report its results."""

import datetime
import json
import os
import selectors
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from uuid import uuid4

from vector2 import _native
from vector2.core import osfs
from vector2.cli.load import folder_of
from vector2.cli.profile_report import write_report
from vector2.core.errors import CliError

_MAX_REPORT = 2 * 1024 * 1024


class _Channel:
    def __init__(self, fd):
        self.fd = fd
        self.pending = b""

    def read(self, timeout):
        deadline = time.monotonic() + timeout
        with selectors.DefaultSelector() as selector:
            selector.register(self.fd, selectors.EVENT_READ)
            while b"\n" not in self.pending:
                left = deadline - time.monotonic()
                if left <= 0 or not selector.select(left):
                    raise TimeoutError
                part = os.read(self.fd, 16384)
                if not part or len(self.pending) + len(part) > _MAX_REPORT:
                    raise ValueError
                self.pending += part
        line, self.pending = self.pending.split(b"\n", 1)
        report = json.loads(line)
        if not isinstance(report, dict):
            raise ValueError
        return report


def _stop(process):
    if process.returncode is None:
        try:
            osfs.kill_group(process)
        except ProcessLookupError:
            pass
        process.wait(timeout=2)


def _wait_exit(process):
    # Keep the leader's PID until cleanup has signalled descendants.
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        state = os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
        if state is not None:
            return state.si_code == os.CLD_EXITED and state.si_status == 0
        time.sleep(0.01)
    raise TimeoutError


def _certificate(folder):
    now = datetime.date.today()
    cert, key = _native.dev_certificate(
        ["127.0.0.1"],
        tuple((now - datetime.timedelta(days=1)).timetuple()[:3]),
        tuple((now + datetime.timedelta(days=1)).timetuple()[:3]),
    )
    for name, text in (("cert.pem", cert), ("key.pem", key)):
        fd = os.open(folder / name, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            stream.write(text)


def command(args):
    """Profile one trusted app process on loopback and create a flame graph."""
    if sys.platform != "linux":
        raise CliError("vector profile needs Linux: it reads Linux process counters and samples. Use WSL on Windows.")
    if not 1 <= args.seconds <= 60 or not 0 <= args.port <= 65535:
        raise CliError("Run the profiler with 1 to 60 seconds and a valid port.")
    path = args.output or Path(f"profile-{args.mode}-{uuid4().hex[:12]}.html")
    if path.exists() or path.is_symlink():
        raise CliError("Choose a new HTML output file.")
    try:
        with tempfile.TemporaryDirectory(prefix="vector-profile-") as directory:
            folder = Path(directory)
            _certificate(folder)
            graph = _capture(args, folder)
        write_report(path, args.mode, graph)
    except FileExistsError:
        raise CliError("Choose a new HTML output file.") from None
    except KeyboardInterrupt:
        raise CliError("Profile interrupted.") from None
    except (OSError, ValueError, RuntimeError, RecursionError, subprocess.SubprocessError):
        raise CliError("Profile failed. Check dev startup, the loopback port and output permissions.") from None
    print(f"Flame graph  {path}")
    return 0


def _capture(args, folder):
    profile_cpu = None
    if args.mode == "cpu":
        from vector2.runtime import profile_cpu

        # Import the sampler before the worker starts. Its sampling window opens with
        # the "Profiling" line, so a slow import would miss the first requests.
        profile_cpu.prepare()
    reader, writer = os.pipe()
    process = None
    try:
        try:
            process = subprocess.Popen(
                [sys.executable, "-I", "-B", "-m", "vector2.cli.profile_worker", str(writer),
                 str(os.getpid()), args.mode, args.target, str(args.port), str(args.seconds), str(folder)],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                pass_fds=(writer,), start_new_session=True,
            )
        finally:
            os.close(writer)
        channel = _Channel(reader)
        ready = channel.read(15)
        port = ready.get("port")
        if type(port) is not int or not 1 <= port <= 65535:
            raise ValueError
        unwinder = profile_cpu.attach(process.pid) if profile_cpu else None
        print(f"Profiling https://127.0.0.1:{port} for {args.seconds} seconds", flush=True)
        print(f"TLS certificate  {folder / 'cert.pem'}", flush=True)
        deadline = time.monotonic() + args.seconds + 15
        sampled = {}
        if profile_cpu:
            sampled = profile_cpu.sample(process.pid, args.seconds, unwinder=unwinder,
                                         project_root=folder_of(args.target).resolve())
        report = channel.read(max(0, deadline - time.monotonic()))
        if not _wait_exit(process):
            raise ValueError
        report["python_samples"] = sampled
        return report
    finally:
        os.close(reader)
        if process is not None:
            _stop(process)
