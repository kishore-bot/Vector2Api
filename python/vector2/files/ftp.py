"""FTP and FTPS client for existing file workflows, built on the standard
library `ftplib` (no extra dependency). This is a client only. A server mode is
not built: the standard library has no server, and a hand-written one is too
large to trust.

Standards: RFC 959 (FTP), RFC 2228 (security extensions), RFC 4217 (FTP over
TLS: AUTH TLS, PBSZ 0, PROT P), RFC 3659 (REST for resume), RFC 2428 (passive
mode, EPSV). Only passive mode is used, and the server's PASV address is not
trusted (`trust_server_pasv_ipv4_address` stays False).

Rules:
- Off unless `enabled = true`. Plain FTP needs `allow_plain = true` and is
  refused for the release flavor. FTPS (explicit TLS) is the default.
- Remote paths are checked by `clean_path` and kept under `root`.
- A host with a private address is refused, unless the call says `allow_private=True`.
- Data connections reuse the control connection's TLS session. vsftpd
  (`require_ssl_reuse`) and FileZilla Server refuse data connections without it.
- `pull` and `push` move files through `Storage`, so tenant, path and quota rules apply.
"""

import asyncio
import ftplib
import os
import posixpath
import ssl
import tempfile
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

from vector2.config.levels import refused
from vector2.core.errors import StartupError
from vector2.files.access import require
from vector2.files.hosts import checked_address
from vector2.files.quota import Quotas
from vector2.storage import paths
from vector2.storage.port import FileRef, TooLarge

CHUNK = 64 * 1024


@dataclass(frozen=True)
class FtpSettings:
    """`[ftp]`. Off by default."""

    enabled: bool = False
    tls: bool = True
    allow_plain: bool = False
    port: int = 21
    root: str = "/"
    timeout: float = 30.0

    def __post_init__(self) -> None:
        if not 1 <= self.port <= 65535:
            raise StartupError("ftp.port must be from 1 to 65535")
        if not self.root.startswith("/") or "\\" in self.root or ".." in self.root.split("/"):
            raise StartupError("ftp.root must be an absolute folder with no .. and no backslash")
        if not 1 <= self.timeout <= 300:
            raise StartupError("ftp.timeout must be from 1 to 300 seconds")


FLAVORS = ("dev", "uat", "release")


def check(settings: FtpSettings, flavor: str) -> None:
    """Refuses FTP when it is off, or when plain FTP is not allowed for `flavor`.
    `flavor` is the app's `config.flavor`. It has no default, so release cannot be missed by omission."""
    if flavor not in FLAVORS:
        raise StartupError(f"the flavor must be one of {FLAVORS}")
    if not settings.enabled:
        raise StartupError("FTP is off. Set ftp.enabled = true to use it for an existing workflow")
    if not settings.tls:
        if refused("ftp.plain", flavor):
            raise StartupError("plain FTP is never allowed in release. Use FTPS with ftp.tls = true")
        if not settings.allow_plain:
            raise StartupError("plain FTP needs ftp.allow_plain = true. Prefer FTPS (ftp.tls = true)")


class _ReuseTLS(ftplib.FTP_TLS):
    """`FTP_TLS` whose data connections reuse the control connection's TLS session."""

    def ntransfercmd(self, cmd, rest=None):
        conn, size = ftplib.FTP.ntransfercmd(self, cmd, rest)
        if self._prot_p:
            conn = self.context.wrap_socket(conn, server_hostname=self.host, session=self.sock.session)
        return conn, size


def connect(settings: FtpSettings, host: str, user: str, password: str, *, flavor: str,
            port: int | None = None, allow_private: bool = False) -> ftplib.FTP:
    """A logged-in, passive session. FTPS when `settings.tls` (the default)."""
    check(settings, flavor)
    address = checked_address(host, port or settings.port, allow_private=allow_private)
    if settings.tls:
        ftp: ftplib.FTP = _ReuseTLS(context=ssl.create_default_context(), encoding="utf-8")
    else:
        ftp = ftplib.FTP(encoding="utf-8")
    ftp.connect(address, port or settings.port, timeout=settings.timeout)
    # TLS checks the certificate against the name, not the address.
    ftp.host = host
    try:
        ftp.login(user, password)
        if settings.tls:
            ftp.prot_p()
        ftp.set_pasv(True)
        ftp.voidcmd("TYPE I")
    except BaseException:
        ftp.close()
        raise
    return ftp


def remote_path(root: str, rel: str) -> str:
    """The server path of a client path, kept under `root`. Raises `Invalid` for bad paths."""
    return posixpath.join(root, paths.clean_path(rel))


def listing(ftp: ftplib.FTP, root: str, rel: str) -> list[str]:
    """Names in a remote folder. An empty folder is an empty list."""
    try:
        return [posixpath.basename(name) for name in ftp.nlst(remote_path(root, rel))]
    except ftplib.error_perm as exc:
        if str(exc).startswith("550"):
            return []
        raise


def download(ftp: ftplib.FTP, root: str, rel: str, local: Path, *, resume: bool = False) -> None:
    """RETR to a local file. With `resume`, asks for REST at the local size and appends."""
    offset = local.stat().st_size if resume and local.exists() else 0
    with open(local, "ab" if offset else "wb") as out:
        ftp.retrbinary(f"RETR {remote_path(root, rel)}", out.write, rest=offset or None)


def upload(ftp: ftplib.FTP, root: str, rel: str, local: Path, *, resume: bool = False) -> None:
    """STOR a local file. With `resume`, asks the server for its size and sends the rest with REST."""
    remote = remote_path(root, rel)
    offset = 0
    if resume:
        try:
            offset = ftp.size(remote) or 0
        except ftplib.error_perm:
            offset = 0
    with open(local, "rb") as handle:
        if offset:
            handle.seek(offset)
        ftp.storbinary(f"STOR {remote}", handle, rest=offset or None)


def _quit(ftp: ftplib.FTP) -> None:
    try:
        ftp.quit()
    except (ftplib.Error, OSError):
        ftp.close()


def _fetch(settings: FtpSettings, host: str, user: str, password: str, flavor: str,
           remote: str, target: Path, max_bytes: int, allow_private: bool) -> None:
    ftp = connect(settings, host, user, password, flavor=flavor, allow_private=allow_private)
    total = 0

    def write(chunk: bytes) -> None:
        nonlocal total
        total += len(chunk)
        if total > max_bytes:
            raise TooLarge(f"the file is bigger than {max_bytes} bytes")
        out.write(chunk)

    try:
        with open(target, "wb") as out:
            ftp.retrbinary(f"RETR {remote}", write)
    finally:
        _quit(ftp)


def _send(settings: FtpSettings, host: str, user: str, password: str, flavor: str,
          remote: str, source: Path, allow_private: bool) -> None:
    ftp = connect(settings, host, user, password, flavor=flavor, allow_private=allow_private)
    try:
        with open(source, "rb") as handle:
            ftp.storbinary(f"STOR {remote}", handle)
    finally:
        _quit(ftp)


def _chunks(path: Path) -> Iterator[bytes]:
    with open(path, "rb") as handle:
        while chunk := handle.read(CHUNK):
            yield chunk


async def pull(settings: FtpSettings, storage, quotas: Quotas, caller, *, host: str, user: str,
               password: str, remote: str, path: str, max_bytes: int, flavor: str,
               allow_private: bool = False) -> FileRef:
    """Downloads `remote` (under `root`) and stores it at `path` in `Storage` for the caller's tenant.
    Needs `files:write`. The bytes go through a private temp file with a size cap. Blocking FTP runs in a thread."""
    require(caller, "files:write")
    check(settings, flavor)
    fd, name = tempfile.mkstemp(prefix="vector-ftp-", suffix=".part")
    os.close(fd)
    temp = Path(name)
    try:
        remote_full = remote_path(settings.root, remote)
        await asyncio.to_thread(_fetch, settings, host, user, password, flavor, remote_full, temp, max_bytes,
                                allow_private)
        size = temp.stat().st_size
        async with quotas.guard(storage, caller.tenant, size):
            return await storage.put(path, _chunks(temp))
    finally:
        temp.unlink(missing_ok=True)


async def push(settings: FtpSettings, storage, caller, *, host: str, user: str, password: str,
               path: str, remote: str, flavor: str, allow_private: bool = False) -> None:
    """Uploads the stored file at `path` to `remote` (under `root`). Needs `files:read`.
    The bytes are staged in a temp file first."""
    require(caller, "files:read")
    check(settings, flavor)
    ref = FileRef(path)
    fd, name = tempfile.mkstemp(prefix="vector-ftp-", suffix=".part")
    temp = Path(name)
    try:
        with os.fdopen(fd, "wb") as out:
            async for chunk in storage.open(ref):
                out.write(chunk)
        remote_full = remote_path(settings.root, remote)
        await asyncio.to_thread(_send, settings, host, user, password, flavor, remote_full, temp, allow_private)
    finally:
        temp.unlink(missing_ok=True)

