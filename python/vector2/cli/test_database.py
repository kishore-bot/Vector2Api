"""An ephemeral PostgreSQL cluster with no network listener."""

import contextlib
import os
import secrets
import shutil
import signal
import subprocess
import tempfile
import time
from pathlib import Path

from vector2.core import osfs
from vector2.core.errors import CliError


_USER = "vector"
_DATABASE = "postgres"
_PORT = 5432  # Names only the socket file inside the private directory.
_INIT_TIMEOUT = 30
_START_TIMEOUT = 10
_STOP_TIMEOUT = 5
_BINARIES = ("initdb", "postgres")


def _commands() -> tuple[list[str], list[str]]:
    folder = os.environ.get("VECTOR_TEST_PG")
    programs = [shutil.which(str(Path(folder).resolve() / name)) for name in _BINARIES] if folder else []
    if not programs or not all(programs):
        programs = [shutil.which(name) for name in _BINARIES]
    if not all(programs):
        raise CliError(
            "E_TEST_DATABASE: Install PostgreSQL or set VECTOR_TEST_PG to its bin folder "
            "with initdb and postgres."
        )
    prefix = []
    if hasattr(os, "getuid") and os.getuid() == 0:
        unshare = shutil.which("unshare")
        if not unshare:
            raise CliError("E_TEST_DATABASE: Run as a regular Linux user or install unshare.")
        # PostgreSQL refuses root. initdb needs a user that exists, and nobody exists everywhere.
        import pwd

        nobody = pwd.getpwnam("nobody")
        prefix = [unshare, "--user", f"--map-user={nobody.pw_uid}", f"--map-group={nobody.pw_gid}"]
    init, server = programs
    return [*prefix, init], [*prefix, server]


def _stop(process: subprocess.Popen, *, graceful: bool = True) -> None:
    if process.poll() is not None:
        return
    if graceful:
        with contextlib.suppress(ProcessLookupError):
            process.send_signal(signal.SIGINT)  # PostgreSQL's fast shutdown.
        with contextlib.suppress(subprocess.TimeoutExpired):
            process.wait(timeout=_STOP_TIMEOUT)
            return
    with contextlib.suppress(ProcessLookupError):
        osfs.kill_group(process)
    process.wait(timeout=_STOP_TIMEOUT)


def _initialize(command: list[str], data: Path, password: str, options: dict) -> None:
    try:
        process = subprocess.Popen(
            [*command, "-D", str(data), "-U", _USER, "--no-locale", "-E", "UTF8",
             "--no-sync", "--auth=scram-sha-256", "--pwfile=/dev/stdin"],
            stdin=subprocess.PIPE, **options,
        )
        try:
            process.communicate((password + "\n").encode(), timeout=_INIT_TIMEOUT)
        finally:
            _stop(process, graceful=False)
            process.stdin.close()
    except (OSError, subprocess.TimeoutExpired):
        raise CliError("E_TEST_DATABASE: PostgreSQL initialization failed. Check the binaries and TMPDIR.") from None
    if process.returncode:
        raise CliError(
            "E_TEST_DATABASE: initdb failed. Check the PostgreSQL install and TMPDIR. "
            "When running as root, enable user namespaces or run as a regular user."
        )


def _wait_ready(process: subprocess.Popen, data: Path) -> None:
    deadline = time.monotonic() + _START_TIMEOUT
    pidfile = data / "postmaster.pid"
    while process.poll() is None and time.monotonic() < deadline:
        # PostgreSQL publishes its startup status in this private cluster's
        # PID file. pg_ctl uses the same fields when waiting for startup.
        with contextlib.suppress(FileNotFoundError):
            with pidfile.open("rb") as file:
                lines = file.read(4096).splitlines()
            if len(lines) >= 8 and lines[0] == str(process.pid).encode() and lines[7].strip() == b"ready":
                return
        time.sleep(0.05)
    raise CliError("E_TEST_DATABASE: PostgreSQL did not start. Check the PostgreSQL install and use a short TMPDIR.")


@contextlib.contextmanager
def isolated_database():
    """Start and remove a private PostgreSQL cluster, yielding its [database] settings."""
    init, server = _commands()
    # Ignore inherited PostgreSQL settings for the isolated cluster.
    env = {key: value for key, value in os.environ.items() if not key.startswith("PG")}
    options = dict(env=env, start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    password = secrets.token_hex(24)
    with contextlib.ExitStack() as stack:
        try:
            directory = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="v2pg-"))).resolve()
            data = directory / "data"
            _initialize(init, data, password, options)
            # PostgreSQL reads this setting as a list of quoted directory names.
            socket_dir = str(directory).replace('"', '""')
            process = subprocess.Popen(
                [*server, "-D", str(data), "-p", str(_PORT), "-c", "listen_addresses=",
                 "-c", f'unix_socket_directories="{socket_dir}"', "-c", "fsync=off"],
                stdin=subprocess.DEVNULL, **options,
            )
            stack.callback(_stop, process)
            _wait_ready(process, data)
        except (OSError, subprocess.TimeoutExpired):
            raise CliError(
                "E_TEST_DATABASE: Cannot start the test cluster. Check the PostgreSQL binaries and TMPDIR."
            ) from None
        yield dict(name=_DATABASE, user=_USER, password=password, host=str(directory), port=_PORT)
