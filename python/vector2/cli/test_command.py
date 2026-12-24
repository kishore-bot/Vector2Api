"""Run project tests through pytest and optional isolated resources."""

import asyncio
import contextlib
import importlib.util
import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

from vector2.core import osfs
from vector2.core.errors import CliError

MARKERS = ("integration", "contract", "security", "performance")


def register(commands):
    """Register the test command and its opt-in modes."""
    test = commands.add_parser("test", help="Run project tests and HTTP/3 scenarios", allow_abbrev=False)
    test.add_argument("paths", nargs="*", metavar="TEST")
    test.add_argument("--app", default="app.py", help="application for --database")
    test.add_argument("--database", action="store_true", help="provision a fresh PostgreSQL test cluster")
    test.add_argument("--jobs", type=int, default=1, metavar="N", help="run independent tests with pytest-xdist")
    test.add_argument("--replay", action="store_true", help="rerun the previous failures with pytest's cache")
    test.add_argument("--watch", action="store_true", help="repeat after Python or configuration changes")
    test.add_argument("--coverage", action="store_true", help="report Python coverage with pytest-cov")
    test.add_argument("--fuzz", action="store_true", help="exercise the local app from OpenAPI on fresh PostgreSQL")
    test.add_argument("--seed", type=int, help="reproduce a generated OpenAPI test run")
    test.add_argument("-k", dest="expression", help="pytest name expression")
    for mark in MARKERS:
        test.add_argument("--" + mark, action="store_true", help="select " + mark + " tests")


def _pytest_args(args, root):
    if not 1 <= args.jobs <= 16:
        raise CliError("Choose 1 to 16 test workers.")
    options = ["-q", "--tb=short", "-p", "vector2.testing_plugin"]
    marks = [mark for mark in MARKERS if getattr(args, mark)]
    if args.jobs > 1:
        if args.database or any(mark != "contract" for mark in marks):
            raise CliError("Use one worker for database, integration, performance and security tests.")
        if importlib.util.find_spec("xdist") is None:
            raise CliError("Install pytest-xdist in this environment or use --jobs 1.")
        options.extend(["-p", "xdist.plugin", "-n", str(args.jobs)])
        excluded = "not integration and not performance and not security"
        marks = [f"({' or '.join(marks)}) and ({excluded})" if marks else excluded]
    if marks:
        options.extend(["-m", " or ".join(marks)])
    if args.coverage:
        if importlib.util.find_spec("pytest_cov") is None:
            raise CliError("Install pytest-cov in this environment or omit --coverage.")
        options.extend(["-p", "pytest_cov.plugin", "--cov=.", "--cov-report=term"])
    if args.replay:
        options.extend(["--last-failed", "--last-failed-no-failures=none"])
    if args.expression:
        options.extend(["-k", args.expression])
    for path in args.paths:
        candidate = Path(path.partition("::")[0])
        if path.startswith(("-", "@")) or not (root / candidate).resolve().is_relative_to(root):
            raise CliError("Choose test paths inside the current project.")
    options.extend(["--", *args.paths])
    return options


def _stop(process):
    if osfs.WINDOWS:
        if process.poll() is None:
            osfs.kill_tree(process)
        return process.wait(timeout=3)
    try:
        osfs.kill_group(process, signal.SIGTERM)
    except ProcessLookupError:
        pass
    # Keep the leader's PID reserved until signalling the group is complete.
    end = time.monotonic() + 1
    while time.monotonic() < end:
        if os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT) is not None:
            break
        time.sleep(0.02)
    try:
        osfs.kill_group(process)
    except ProcessLookupError:
        pass
    return process.wait(timeout=3)


def _run(options, app, database):
    read_fd = write_fd = None
    process = None
    env = dict(os.environ)
    env.pop("PYTEST_ADDOPTS", None)
    env.pop("PYTEST_PLUGINS", None)
    env["PYTEST_DISABLE_PLUGIN_AUTOLOAD"] = "1"
    env["VECTOR_FLAVOR"] = "dev"
    try:
        if database is not None:
            read_fd, write_fd = os.pipe()
            payload = json.dumps(database).encode()
            if len(payload) > 4096:
                raise CliError("The isolated database settings exceed the internal limit.")
            os.write(write_fd, payload)
            os.close(write_fd)
            write_fd = None
        if osfs.WINDOWS:
            process = subprocess.Popen(
                [sys.executable, "-I", "-B", "-m", "vector2.cli.test_worker",
                 "-1", str(os.getpid()), app, *options],
                env=env, creationflags=subprocess.CREATE_NEW_PROCESS_GROUP,
            )
            return process.wait()
        process = subprocess.Popen(
            [sys.executable, "-I", "-B", "-m", "vector2.cli.test_worker",
             str(read_fd if read_fd is not None else -1), str(os.getpid()), app, *options],
            env=env, pass_fds=() if read_fd is None else (read_fd,), start_new_session=True,
        )
        state = os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOWAIT)
        return state.si_status if state.si_code == os.CLD_EXITED else 1
    finally:
        for fd in (read_fd, write_fd):
            if fd is not None:
                os.close(fd)
        if process is not None:
            _stop(process)


@contextlib.contextmanager
def _signals():
    def interrupted(*_):
        raise KeyboardInterrupt

    previous = {}
    try:
        # Windows has no SIGTERM from a console; Ctrl+Break is its stop signal.
        codes = (signal.SIGTERM, signal.SIGBREAK) if osfs.WINDOWS else (signal.SIGTERM, getattr(signal, "SIGHUP", signal.SIGTERM))
        for code in codes:
            previous[code] = signal.signal(code, interrupted)
        yield
    finally:
        for code, handler in previous.items():
            signal.signal(code, handler)


def command(args) -> int:
    """Run tests from the current project with optional disposable PostgreSQL."""
    if sys.platform not in ("linux", "win32"):
        raise CliError("Run vector test on Linux or Windows.")
    database_mode = args.database or args.fuzz
    if database_mode and osfs.WINDOWS:
        raise CliError("An isolated test database needs Linux. Use WSL for --database or --fuzz.")
    if args.seed is not None and not args.fuzz:
        raise CliError("Use --seed with --fuzz.")
    if not args.fuzz and importlib.util.find_spec("pytest") is None:
        raise CliError("Install pytest in the Vector environment before running tests.")
    root = Path.cwd()
    if args.fuzz:
        if (args.jobs != 1 or args.watch or args.coverage or args.replay or args.expression or
                args.paths or any(getattr(args, mark) for mark in MARKERS)):
            raise CliError("Run --fuzz separately from pytest selections and options.")
        seed = args.seed if args.seed is not None else 0
        if not 0 <= seed < 2**64:
            raise CliError("Choose a --seed from 0 to 2**64 - 1.")
        options = ["--vector-fuzz", str(seed)]
    else:
        options = _pytest_args(args, root)
    context = contextlib.nullcontext
    if database_mode:
        from vector2.cli.test_database import isolated_database
        context = isolated_database
    files = None
    if args.watch:
        from vector2.cli.dev import Files
        files = Files(root)
    try:
        with _signals():
            while True:
                with context() as database:
                    status = _run(options, args.app, database)
                if files is None:
                    return status
                print("Waiting for Python or configuration changes. Press Ctrl+C to stop.", flush=True)
                asyncio.run(files.changed())
    except KeyboardInterrupt:
        return 130
    except (OSError, subprocess.SubprocessError):
        raise CliError("The test worker could not start or stop. Check the project and Python environment.") from None
