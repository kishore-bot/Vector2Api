"""Local disk: files in one folder of the project.

Every step goes through a directory file descriptor and `O_NOFOLLOW`, so a
symlink planted in the folder cannot send a read or write outside it, even if
it is swapped in while a request runs. It needs a system with `dir_fd` support
(Linux). Windows support comes after the Linux sign-off (P48).
"""

import asyncio
import errno
import os
import secrets
import stat
from collections.abc import AsyncIterator
from contextlib import suppress
from pathlib import Path

from vector2.core.errors import Forbidden, Invalid, NotFound, StartupError
from vector2.storage.port import Backend, Key, Writer

CHUNK = 64 * 1024
_DIR = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_CLOEXEC", 0)
_READ = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_CLOEXEC", 0)
_NEW = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_CLOEXEC", 0)


def available() -> bool:
    """Whether this system can confine files the way `LocalBackend` needs."""
    needed = (os.open, os.stat, os.mkdir, os.unlink, os.rename)  # os.replace shares rename's dir_fd support
    return hasattr(os, "O_NOFOLLOW") and hasattr(os, "O_DIRECTORY") and all(
        func in os.supports_dir_fd for func in needed
    )


def _typed(e: OSError) -> None:
    """Raises the typed error for a system error. Never returns."""
    if isinstance(e, (FileNotFoundError, IsADirectoryError)) or e.errno == errno.ENOTDIR:
        raise NotFound("there is no such file") from e
    if e.errno == errno.ELOOP:
        raise Forbidden("the path leads through a link, which storage refuses") from e
    raise e


def _missing(e: OSError) -> bool:
    """Whether a folder on the way is absent, which means no file either."""
    return isinstance(e, FileNotFoundError) or e.errno == errno.ENOTDIR


def _open_dir(root: Path, parts: Key, create: bool) -> int:
    """A file descriptor of the folder `root/parts`. Each level is opened from
    its parent, never by a full path, and a link is refused."""
    if create:
        os.makedirs(root, mode=0o700, exist_ok=True)
    fd = os.open(root, _DIR)
    try:
        for name in parts:
            try:
                nxt = os.open(name, _DIR, dir_fd=fd)
            except FileNotFoundError:
                if not create:
                    raise
                os.mkdir(name, 0o700, dir_fd=fd)
                nxt = os.open(name, _DIR, dir_fd=fd)
            os.close(fd)
            fd = nxt
        return fd
    except BaseException:
        os.close(fd)
        raise


class _LocalWriter(Writer):
    """Bytes go to a hidden temporary file in the target folder, and only
    `commit` renames it. A name that starts with a dot is never a file of a
    client, so a crash leaves nothing visible."""

    def __init__(self, dfd: int, name: str):
        self._dfd = dfd
        self._name = name
        self._tmp = f".upload-{secrets.token_hex(12)}"
        self._fd = -1

    async def write(self, data: bytes) -> None:
        await asyncio.to_thread(self._write, data)

    async def commit(self) -> None:
        await asyncio.to_thread(self._commit)

    async def abort(self) -> None:
        await asyncio.to_thread(self._abort)

    def _write(self, data: bytes) -> None:
        view = memoryview(data)
        try:
            while view:
                view = view[os.write(self._fd, view):]
        except OSError as e:
            _typed(e)

    def _commit(self) -> None:
        try:
            os.close(self._fd)
            self._fd = -1
            os.replace(self._tmp, self._name, src_dir_fd=self._dfd, dst_dir_fd=self._dfd)
        except OSError as e:
            self._abort()
            _typed(e)
        finally:
            self._close_dir()

    def _abort(self) -> None:
        if self._fd >= 0:
            with suppress(OSError):
                os.close(self._fd)
            self._fd = -1
        if self._dfd >= 0:
            with suppress(OSError):
                os.unlink(self._tmp, dir_fd=self._dfd)
        self._close_dir()

    def _close_dir(self) -> None:
        if self._dfd >= 0:
            os.close(self._dfd)
            self._dfd = -1


class LocalBackend(Backend):
    """Files under `root`. The folder is made when the first file is written."""

    def __init__(self, root: Path):
        if not available():
            raise StartupError(
                "[storage] provider = \"local\" needs a system with dir_fd support, such as Linux. "
                "Windows support comes after the Linux sign-off"
            )
        self.root = root

    async def begin(self, key: Key) -> Writer:
        return await asyncio.to_thread(self._begin, key)

    def _begin(self, key: Key) -> Writer:
        try:
            dfd = _open_dir(self.root, key[:-1], create=True)
        except OSError as e:
            if e.errno in (errno.ENOTDIR, errno.EEXIST):
                raise Invalid("a folder of this path is already a file") from e
            _typed(e)
        writer = _LocalWriter(dfd, key[-1])
        try:
            writer._fd = os.open(writer._tmp, _NEW, 0o600, dir_fd=dfd)
        except OSError as e:
            writer._close_dir()
            _typed(e)
        return writer

    async def read(self, key: Key) -> AsyncIterator[bytes]:
        fd = await asyncio.to_thread(self._open_read, key)
        try:
            while True:
                chunk = await asyncio.to_thread(os.read, fd, CHUNK)
                if not chunk:
                    return
                yield chunk
        finally:
            os.close(fd)

    def _open_read(self, key: Key) -> int:
        try:
            dfd = _open_dir(self.root, key[:-1], create=False)
        except OSError as e:
            _typed(e)
        try:
            fd = os.open(key[-1], _READ, dir_fd=dfd)
        except OSError as e:
            _typed(e)
        finally:
            os.close(dfd)
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            os.close(fd)
            raise NotFound("there is no such file")
        return fd

    async def size(self, key: Key) -> int | None:
        return await asyncio.to_thread(self._size, key)

    def _size(self, key: Key) -> int | None:
        try:
            dfd = _open_dir(self.root, key[:-1], create=False)
        except OSError as e:
            if _missing(e):
                return None
            _typed(e)
        try:
            found = os.stat(key[-1], dir_fd=dfd, follow_symlinks=False)
        except FileNotFoundError:
            return None
        except OSError as e:
            _typed(e)
        finally:
            os.close(dfd)
        return found.st_size if stat.S_ISREG(found.st_mode) else None

    async def delete(self, key: Key) -> None:
        await asyncio.to_thread(self._delete, key)

    def _delete(self, key: Key) -> None:
        try:
            dfd = _open_dir(self.root, key[:-1], create=False)
        except OSError as e:
            _typed(e)
        try:
            os.unlink(key[-1], dir_fd=dfd)
        except OSError as e:
            _typed(e)
        finally:
            os.close(dfd)

    async def files(self, folder: Key, limit: int) -> list[Key]:
        return await asyncio.to_thread(self._files, folder, limit)

    def _files(self, folder: Key, limit: int) -> list[Key]:
        try:
            top = _open_dir(self.root, folder, create=False)
        except OSError as e:
            if _missing(e):
                return []
            _typed(e)
        found: list[Key] = []
        stack: list[tuple[int, Key]] = [(top, folder)]
        try:
            while stack:
                fd, prefix = stack.pop()
                try:
                    with os.scandir(fd) as entries:
                        for entry in entries:
                            if entry.name.startswith("."):
                                continue
                            if entry.is_dir(follow_symlinks=False):
                                child = os.open(entry.name, _DIR, dir_fd=fd)
                                stack.append((child, (*prefix, entry.name)))
                            elif entry.is_file(follow_symlinks=False):
                                if len(found) >= limit:
                                    raise Invalid(f"a folder holds more than {limit} files. List it in parts")
                                found.append((*prefix, entry.name))
                finally:
                    os.close(fd)
        except OSError as e:
            _typed(e)
        finally:
            for fd, _ in stack:
                os.close(fd)
        return found
