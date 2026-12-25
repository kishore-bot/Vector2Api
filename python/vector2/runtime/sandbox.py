"""Subprocess runner for untrusted Python code written by a tool or a model.

What this gives, on POSIX:
- a separate interpreter started with `-I -S -B` (no user site, no site-packages, no .pyc writes);
- an empty environment (no keys, tokens or proxy settings are inherited);
- a fresh temporary working folder that is deleted afterwards;
- stdin closed; stdout and stderr each capped in bytes, and the process is killed past the cap;
- a wall-clock timeout that kills the whole process group;
- rlimits for CPU seconds, address space, open files and the largest file the child may write.

On Linux the run is also isolated, with new user, mount, network, PID, IPC and UTS namespaces:
- no network: only a loopback device that is down;
- a private root on a 64 MiB tmpfs that holds the working folder, with the system and Python
  folders and a few devices bound read-only, and no /proc, /home, /etc or other host files;
- no host processes: the code is PID 1 of its own namespace;
- no capabilities: the code runs as an unprivileged user of its namespace with no_new_privs.

When Linux refuses the namespaces (some containers and distributions turn off unprivileged
user namespaces), or on other systems, a run fails closed with `Unavailable` unless the caller
passes `allow_weak=True`. A weak run keeps only the limits above: it has no network isolation
and no filesystem confinement. `Outcome.isolated` and `Outcome.limits` say which one ran.

Not covered: no seccomp syscall filter and no process-count limit (RLIMIT_NPROC is per user
and would break the host). AF_VSOCK sockets are not tied to a network namespace, so on a VM
(WSL included) the code can still try vsock ports of the host. The kernel stays shared, so treat this as a strong limit layer and
add a VM for hostile code that may hold kernel exploits.
"""

import asyncio
import json
import os
import re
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
_ISOLATION = sys.platform == "linux"
_SCRATCH_MB = 64
# Folders the interpreter needs, shown read-only inside the private root.
_SYSTEM = ("/usr", "/lib", "/lib64", "/lib32", "/bin", "/sbin")
_FILES = ("/etc/ld.so.cache", "/dev/null", "/dev/zero", "/dev/random", "/dev/urandom")

# Runs as a trusted program in its own interpreter, before the untrusted code. It sets up the
# namespaces, forks PID 1 of the new PID namespace, and that child execs the untrusted code.
_LAUNCHER = r"""
import ctypes, json, os, resource, shutil, signal, socket, struct, sys

plan, code = json.loads(sys.argv[1]), sys.argv[2]
status = plan["status"]
os.set_inheritable(status, False)
libc = ctypes.CDLL(None, use_errno=True)
libc.mount.argtypes = (ctypes.c_char_p,) * 3 + (ctypes.c_ulong, ctypes.c_char_p)
RDONLY, NOSUID, NODEV, NOEXEC, REMOUNT, BIND, REC, PRIVATE = 1, 2, 4, 8, 32, 4096, 16384, 1 << 18
KEEP = NOSUID | NODEV | NOEXEC | 2048  # and nodiratime
NOATIME, RELATIME, STRICTATIME = 1024, 1 << 21, 1 << 24

def mount(source, target, kind, flags, data=None):
    args = [None if v is None else os.fsencode(v) for v in (source, target, kind, data)]
    if libc.mount(args[0], args[1], args[2], flags, args[3]) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), target)

def unescape(text):
    return text.encode().decode("unicode_escape").encode("latin-1").decode()

def read_only(target):
    # Each mount below the bind keeps its flags and becomes read-only; a failure stops the run.
    with open("/proc/self/mountinfo") as table:
        points = [unescape(line.split()[4]) for line in table]
    for point in points:
        if point == target or point.startswith(target.rstrip("/") + "/"):
            flags = os.statvfs(point).f_flag
            atime = NOATIME if flags & 1024 else RELATIME if flags & 4096 else STRICTATIME
            mount(None, point, None, REMOUNT | BIND | RDONLY | (flags & KEEP) | atime)

def write(path, text):
    with open(path, "w") as stream:
        stream.write(text)

uid, gid = os.geteuid(), os.getegid()
os.unshare(os.CLONE_NEWUSER | os.CLONE_NEWNS | os.CLONE_NEWNET | os.CLONE_NEWPID
           | os.CLONE_NEWIPC | os.CLONE_NEWUTS)
write("/proc/self/setgroups", "deny")
write("/proc/self/uid_map", f"1000 {uid} 1")  # never 0 inside, so exec drops every capability
write("/proc/self/gid_map", f"1000 {gid} 1")
mount(None, "/", None, REC | PRIVATE)
scratch = plan["scratch"]
mount("tmpfs", scratch, "tmpfs", NOSUID | NODEV, f"size={plan['size']}m,mode=0755")
os.write(status, b"N")  # the namespaces are there: what fails from here on is not the system's refusal
root = scratch + "/root"
os.mkdir(root, 0o755)
for path, target in plan["links"]:
    os.makedirs(os.path.dirname(root + path), exist_ok=True)
    os.symlink(target, root + path)
for path in plan["folders"]:
    os.makedirs(root + path, exist_ok=True)
    mount(path, root + path, None, BIND | REC)
    read_only(root + path)
for path in plan["files"]:
    os.makedirs(os.path.dirname(root + path), exist_ok=True)
    open(root + path, "x").close()
    mount(path, root + path, None, BIND)
    read_only(root + path)  # devices still read and write; their inodes cannot change
os.makedirs(root + scratch, mode=0o700)
if plan["loopback"]:
    import fcntl
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as link:
        fcntl.ioctl(link, 0x8914, struct.pack("16sh22x", b"lo", 1))  # SIOCSIFFLAGS, IFF_UP
    os.makedirs(root + "/etc", exist_ok=True)
    write(root + "/etc/hosts", "127.0.0.1 localhost\n::1 localhost\n")
    write(root + "/etc/nsswitch.conf", "hosts: files\n")
if plan["copy"]:
    shutil.copytree(plan["copy"], root + scratch, dirs_exist_ok=True)
for name, most in plan["limits"]:
    resource.setrlimit(getattr(resource, name), (most, most))

child = os.fork()
if child == 0:
    try:
        os.chroot(root)
        os.chdir(scratch)
        if libc.prctl(38, 1, 0, 0, 0) != 0:  # PR_SET_NO_NEW_PRIVS
            raise OSError(ctypes.get_errno(), "no_new_privs")
        os.write(status, b"R")
        os.execve(plan["python"], [plan["python"], *plan["options"], "-c", code, *sys.argv[3:]], plan["env"])
    finally:
        os._exit(127)
# The runner kills the code through this host PID: the code may leave the process group.
os.write(status, f"P{child}\n".encode())
os.close(status)
_, wait_status = os.waitpid(child, 0)
if os.WIFSIGNALED(wait_status):
    number = os.WTERMSIG(wait_status)
    signal.signal(number, signal.SIG_DFL)
    os.kill(os.getpid(), number)
os._exit(os.waitstatus_to_exitcode(wait_status))
"""


@dataclass(frozen=True, slots=True)
class Outcome:
    """The result of one sandboxed run. Output is truncated at the byte cap."""

    returncode: int | None
    stdout: bytes
    stderr: bytes
    timed_out: bool
    truncated: bool
    limits: str
    isolated: bool = False

    @property
    def ok(self) -> bool:
        return self.returncode == 0 and not self.timed_out and not self.truncated


@dataclass(frozen=True, slots=True)
class Project:
    """More than one snippet: a project copied into the scratch folder, with the packages it needs."""

    copy: str
    packages: tuple[str, ...]
    size_mb: int
    limits: tuple[tuple[str, int], ...]


def _links_on(path: str) -> list[tuple[str, str]]:
    """Every symbolic link the system follows from `path` to the real file, with its target."""
    links, done, left = [], "/", [part for part in path.split("/") if part]
    while left and len(links) < 40:
        here = os.path.join(done, left.pop(0))
        if os.path.islink(here):
            target = os.readlink(here)
            links.append((here, target))
            whole = os.path.normpath(os.path.join(done, target))
            done, left = "/", [part for part in whole.split("/") if part] + left
        else:
            done = here
    return links


def _plan(scratch: str, status: int, env: dict, project: Project | None = None) -> str:
    """What the launcher shows inside the private root: the system and this interpreter, read-only.

    A project also gets its packages, its own loopback device and a copy of its files."""
    python = os.path.realpath(sys.executable)
    folders, links = [], []
    for path in _SYSTEM:
        if os.path.islink(path):
            links.append((path, os.readlink(path)))
        elif os.path.isdir(path):
            folders.append(path)
    needed = (os.path.realpath(sys.base_prefix), os.path.dirname(python), *(project.packages if project else ()))
    for path in sorted(needed, key=len):  # a folder inside another one is there already
        covered = any(path == folder or path.startswith(folder + "/") for folder in folders)
        if not covered and os.path.isdir(path):
            folders.append(path)
    if project:  # python of a virtual environment is found through links, some of them folders
        links += [link for link in _links_on(sys.executable)
                  if not any(link[0].startswith(folder + "/") for folder in folders)
                  and link[0] not in [path for path, _ in links]]
    files = [path for path in _FILES if os.path.exists(path)]
    return json.dumps({
        "scratch": scratch, "size": project.size_mb if project else _SCRATCH_MB, "status": status,
        "python": sys.executable if project else python,  # a virtual environment is found by its own path
        "options": ["-I", "-B"] if project else ["-I", "-S", "-B"],
        "env": env, "folders": folders, "links": links, "files": files, "loopback": project is not None,
        "copy": project.copy if project else None, "limits": project.limits if project else [],
    })


def launch(scratch: str, status: int, env: dict, code: str, *, project: Project | None = None,
           arguments: tuple[str, ...] = ()) -> tuple[str, ...]:
    """The command that isolates itself and then runs `code`. It reports on the pipe `status`."""
    return (sys.executable, "-I", "-S", "-B", "-c", _LAUNCHER, _plan(scratch, status, env, project), code, *arguments)


async def _started(read_end: int, launcher: int) -> tuple[bool, int | None]:
    """Whether the launcher's child is isolated and about to exec the code, and a pidfd for it."""
    loop = asyncio.get_running_loop()
    reader = asyncio.StreamReader()
    transport, _ = await loop.connect_read_pipe(lambda: asyncio.StreamReaderProtocol(reader),
                                                os.fdopen(read_end, "rb", buffering=0))
    try:
        status = await reader.read()  # N, the child's R and the launcher's P<pid>, until EOF
    finally:
        transport.close()
    return isolated_child(status, launcher)


def isolated_child(status: bytes, launcher: int) -> tuple[bool, int | None]:
    """Reads the launcher's report: whether the code runs isolated, and a pidfd that can kill it."""
    found = re.search(rb"P([0-9]{1,10})\n", status)
    if len(status) > 64 or b"R" not in status or found is None:
        return False, None
    pid = int(found[1])
    try:
        pidfd = os.pidfd_open(pid)
    except OSError:
        return False, None
    try:
        # The pidfd holds this process; check it is still the launcher's child, not a reused PID.
        with open(f"/proc/{pid}/stat", "rb") as stream:
            parent = int(stream.read().rsplit(b")", 1)[1].split()[1])
    except (OSError, ValueError, IndexError):
        parent = None
    if parent != launcher:
        os.close(pidfd)
        return False, None
    return True, pidfd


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


def _kill(process, pidfd: int | None = None) -> None:
    try:
        if _POSIX:
            os.killpg(process.pid, signal.SIGKILL)
        else:
            process.kill()
    except (ProcessLookupError, PermissionError, OSError):
        pass
    if pidfd is not None:
        # PID 1 of the sandbox namespace: every process inside ends with it.
        try:
            signal.pidfd_send_signal(pidfd, signal.SIGKILL)
        except OSError:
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
    isolate = _ISOLATION and _POSIX
    if not isolate and not allow_weak:
        raise Unavailable("This system cannot isolate the sandbox. Run on Linux, or pass allow_weak=True "
                          "for limits without network or filesystem isolation.")

    env = {"PYTHONIOENCODING": "utf-8"}
    if os.name == "nt" and "SYSTEMROOT" in os.environ:
        env["SYSTEMROOT"] = os.environ["SYSTEMROOT"]  # Windows cannot start Python without it.
    limits = "timeout, output cap, empty environment" if not _POSIX else (
        f"timeout, output cap, empty environment, {memory_mb} MiB memory, {cpu_seconds}s CPU, "
        "64 open files, 16 MiB files")
    weak = ", no network isolation, no filesystem confinement"

    with tempfile.TemporaryDirectory(prefix="vector2-sandbox-") as scratch:
        kwargs = {"preexec_fn": _preexec(memory_mb, cpu_seconds)} if _POSIX else {}
        isolated, pidfd = False, None
        if isolate:
            read_end, write_end = os.pipe()
            try:
                process = await asyncio.create_subprocess_exec(
                    *launch(scratch, write_end, env, code),
                    cwd=scratch, env=env, stdin=asyncio.subprocess.DEVNULL, pass_fds=(write_end,),
                    stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE, **kwargs,
                )
            except BaseException:
                os.close(read_end)
                raise
            finally:
                os.close(write_end)
            try:
                async with asyncio.timeout(MAX_TIMEOUT):
                    isolated, pidfd = await _started(read_end, process.pid)
            except TimeoutError:
                pass
            except BaseException:
                _kill(process)
                raise
            if not isolated:
                _kill(process)
                await process.communicate()
                if not allow_weak:
                    raise Unavailable("Linux refused the sandbox namespaces (unprivileged user namespaces "
                                      "may be off). Pass allow_weak=True for limits without isolation.")
        if not isolated:
            limits += weak
            process = await asyncio.create_subprocess_exec(
                sys.executable, "-I", "-S", "-B", "-c", code,
                cwd=scratch, env=env, stdin=asyncio.subprocess.DEVNULL,
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE, **kwargs,
            )
        else:
            limits += (f", no network, private root with read-only system folders, {_SCRATCH_MB} MiB scratch, "
                       "own process IDs")
        timed_out = truncated = False
        out_task = err_task = None
        try:
            async with asyncio.timeout(timeout):
                # Stop the process as soon as either stream passes the cap; the other
                # stream then ends too, instead of waiting for the process to exit.
                pending = {out_task := asyncio.create_task(_drain(process.stdout, output_bytes)),
                           err_task := asyncio.create_task(_drain(process.stderr, output_bytes))}
                while pending:
                    done, pending = await asyncio.wait(pending, return_when=asyncio.FIRST_COMPLETED)
                    if any(task.result()[1] for task in done):
                        _kill(process, pidfd)
                (out, out_cut), (err, err_cut) = out_task.result(), err_task.result()
                truncated = out_cut or err_cut
                # communicate() reads the rest of the pipes and closes them. wait() would
                # leave a cut-off pipe open, and the transport would leak.
                await process.communicate()
        except TimeoutError:
            timed_out = True
            _kill(process, pidfd)
            for task in (out_task, err_task):
                task.cancel()
            out, err = b"", b""
            await process.communicate()
        except BaseException:
            # A cancelled caller must not leave the code running.
            _kill(process, pidfd)
            for task in (out_task, err_task):
                if task is not None:
                    task.cancel()
            raise
        finally:
            if pidfd is not None:
                os.close(pidfd)
        return Outcome(process.returncode, out, err, timed_out, truncated, limits, isolated)
