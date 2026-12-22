"""Subprocess runner for untrusted Python code written by a tool or a model.

What this gives, on POSIX:
- a separate interpreter started with `-I -S -B` (no user site, no site-packages, no .pyc writes);
- an empty environment (no keys, tokens or proxy settings are inherited);
- a fresh temporary working folder that is deleted afterwards;
- stdin closed; stdout and stderr each capped in bytes, and the process is killed past the cap;
- a wall-clock timeout that kills the whole process group;
- rlimits for CPU seconds, address space, open files and the largest file the child may write.

What this does NOT give (say so when relying on it):
- no network isolation: the child can open any socket the OS user can;
- no filesystem confinement: the child can read and write any path the OS user can reach;
- no namespaces, containers, seccomp or syscall filters;
- no process-count limit (RLIMIT_NPROC is per user and would break the host);
- on Windows there are no rlimits, so a run fails closed unless the caller passes `allow_weak=True`,
  which keeps only the timeout, output cap, empty environment and temporary folder.

For untrusted code that must not reach the network or the disk, run this module inside a
container or VM. Treat this as a limit layer, not as the isolation boundary.
"""

import asyncio
import os
import signal
import sys
import tempfile
from dataclasses import dataclass

from vector2.core.errors import Invalid, Unavailable


MAX_CODE_BYTES = 64 * 1024
MAX_TIMEOUT = 30.0
MAX_MEMORY_MB = 1024
MAX_OUTPUT = 1024 * 1024
_POSIX = os.name == "posix"


@dataclass(frozen=True, slots=True)
class Outcome:
    """The result of one sandboxed run. Output is truncated at the byte cap."""

    returncode: int | None
    stdout: bytes
    stderr: bytes
    timed_out: bool
    truncated: bool
    limits: str

    @property
    def ok(self) -> bool:
        return self.returncode == 0 and not self.timed_out and not self.truncated


def _preexec(memory_mb: int, cpu_seconds: int):
    import resource

    def limit():
        os.setsid()
        resource.setrlimit(resource.RLIMIT_CPU, (cpu_seconds, cpu_seconds + 1))
        resource.setrlimit(resource.RLIMIT_AS, (memory_mb << 20, memory_mb << 20))
        resource.setrlimit(resource.RLIMIT_NOFILE, (64, 64))
        resource.setrlimit(resource.RLIMIT_FSIZE, (16 << 20, 16 << 20))

    return limit


async def _drain(stream, limit: int) -> tuple[bytes, bool]:
    data = bytearray()
    while True:
        chunk = await stream.read(4096)
        if not chunk:
            return bytes(data), False
        if len(data) + len(chunk) > limit:
            data += chunk[: limit - len(data)]
            return bytes(data), True
        data += chunk


def _kill(process) -> None:
    try:
        if _POSIX:
            os.killpg(process.pid, signal.SIGKILL)
        else:
            process.kill()
    except (ProcessLookupError, PermissionError, OSError):
        pass


async def run_python(code: str, *, timeout: float = 5.0, memory_mb: int = 256, cpu_seconds: int = 5,
                     output_bytes: int = 65536, allow_weak: bool = False) -> Outcome:
    """Run a Python snippet under the limits above and return what it printed and how it ended."""
    if type(code) is not str or "\x00" in code or len(code.encode("utf-8")) > MAX_CODE_BYTES:
        raise Invalid("Supply Python code of at most 64 KiB without NUL characters.")
    if not (isinstance(timeout, (int, float)) and 0 < timeout <= MAX_TIMEOUT):
        raise Invalid("Set the sandbox timeout above 0 and up to 30 seconds.")
    if type(memory_mb) is not int or not 16 <= memory_mb <= MAX_MEMORY_MB:
        raise Invalid("Set the sandbox memory limit from 16 to 1024 MiB.")
    if type(cpu_seconds) is not int or not 1 <= cpu_seconds <= 30:
        raise Invalid("Set the sandbox CPU limit from 1 to 30 seconds.")
    if type(output_bytes) is not int or not 1 <= output_bytes <= MAX_OUTPUT:
        raise Invalid("Cap sandbox output from 1 byte to 1 MiB.")
    if not _POSIX and not allow_weak:
        raise Unavailable("This platform has no rlimits. Run in WSL or Linux, or pass allow_weak=True.")

    env = {"PYTHONIOENCODING": "utf-8"}
    if os.name == "nt" and "SYSTEMROOT" in os.environ:
        env["SYSTEMROOT"] = os.environ["SYSTEMROOT"]  # Windows cannot start Python without it.
    limits = "timeout, output cap, empty environment" if not _POSIX else (
        f"timeout, output cap, empty environment, {memory_mb} MiB memory, {cpu_seconds}s CPU, "
        "64 open files, 16 MiB files")

    with tempfile.TemporaryDirectory(prefix="vector2-sandbox-") as scratch:
        kwargs = {"preexec_fn": _preexec(memory_mb, cpu_seconds)} if _POSIX else {}
        process = await asyncio.create_subprocess_exec(
            sys.executable, "-I", "-S", "-B", "-c", code,
            cwd=scratch, env=env, stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE, **kwargs,
        )
        timed_out = truncated = False
        try:
            async with asyncio.timeout(timeout):
                # Stop the process as soon as either stream passes the cap; the other
                # stream then ends too, instead of waiting for the process to exit.
                pending = {out_task := asyncio.create_task(_drain(process.stdout, output_bytes)),
                           err_task := asyncio.create_task(_drain(process.stderr, output_bytes))}
                while pending:
                    done, pending = await asyncio.wait(pending, return_when=asyncio.FIRST_COMPLETED)
                    if any(task.result()[1] for task in done):
                        _kill(process)
                (out, out_cut), (err, err_cut) = out_task.result(), err_task.result()
                truncated = out_cut or err_cut
                # communicate() reads the rest of the pipes and closes them. wait() would
                # leave a cut-off pipe open, and the transport would leak.
                await process.communicate()
        except TimeoutError:
            timed_out = True
            _kill(process)
            for task in (out_task, err_task):
                task.cancel()
            out, err = b"", b""
            await process.communicate()
        return Outcome(process.returncode, out, err, timed_out, truncated, limits)
