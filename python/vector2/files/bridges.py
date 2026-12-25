"""SFTP and SMB bridges: pull a remote file into `Storage`, or push a stored
file out. Each uses a third-party library that is imported only when the
bridge runs, so the core never needs it.

- SFTP: `asyncssh`, SFTP protocol version 3 (draft-ietf-secsh-filexfer-02,
  the version OpenSSH speaks). A `known_hosts` file is required. `None` is
  refused, because it turns host key checks off.
- SMB: `smbprotocol` (`smbclient` API), SMB 2 and 3 per [MS-SMB2]. The session
  is registered with encryption on. Its calls are blocking, so they run in a
  thread, and a pull is capped by `max_bytes` before any byte is read.

Remote paths are `clean_path` checks under a configured root, and quotas apply
to every write into `Storage`.

A host with a private address is refused, unless the call says `allow_private=True`.
Without it the connection goes to the checked address: SFTP still looks up the host
key by name, and SMB signs in without Kerberos.
"""

import asyncio
import posixpath
from collections.abc import AsyncIterator

from vector2.core.errors import Invalid, StartupError
from vector2.files.access import require
from vector2.files.hosts import checked_address
from vector2.files.quota import Quotas
from vector2.storage import paths
from vector2.storage.port import FileRef, TooLarge

CHUNK = 64 * 1024


def _import(name: str):
    try:
        return __import__(name)
    except ImportError:
        raise StartupError(f"this bridge needs the {name} package. Install it in your project first") from None


def _need_host_key(known_hosts) -> None:
    if not known_hosts:
        raise Invalid("SFTP needs a known_hosts file. Host key checks cannot be turned off")


async def _sftp_server(host: str, port: int, allow_private: bool) -> tuple[str, dict[str, str]]:
    """The address to connect to, and how the host key is still looked up by name."""
    address = await asyncio.to_thread(checked_address, host, port, allow_private=allow_private)
    return address, {} if address == host else {"host_key_alias": host}


def _smb_server(server: str, share_root: str, allow_private: bool) -> tuple[str, str]:
    """The server and the share root to use. `share_root` names the host that is really
    connected to, so it must be `server`. Blocking."""
    address = checked_address(server, 445, allow_private=allow_private)
    if allow_private:
        return server, share_root
    name, slash, rest = share_root.removeprefix("\\\\").partition("\\")
    if not share_root.startswith("\\\\") or not slash or name.lower() != server.lower():
        raise Invalid("share_root must start with \\\\ and the name of the server")
    return address, f"\\\\{address}\\{rest}"


async def sftp_pull(storage, quotas: Quotas, caller, *, host: str, username: str, known_hosts: str,
                    remote_root: str, remote: str, path: str, password: str | None = None,
                    client_keys: list[str] | None = None, port: int = 22,
                    allow_private: bool = False) -> FileRef:
    """Streams a remote SFTP file into `Storage` at `path`. Needs `files:write`."""
    require(caller, "files:write")
    _need_host_key(known_hosts)
    if not password and not client_keys:
        raise Invalid("SFTP needs a password or client_keys")
    asyncssh = _import("asyncssh")
    remote_path = posixpath.join(remote_root, paths.clean_path(remote))
    address, alias = await _sftp_server(host, port, allow_private)
    async with asyncssh.connect(address, port=port, username=username, password=password,
                                client_keys=client_keys, known_hosts=known_hosts, **alias) as conn:
        async with conn.start_sftp_client() as sftp:
            size = await sftp.getsize(remote_path)
            async with quotas.guard(storage, caller.tenant, size):
                async with sftp.open(remote_path, "rb") as handle:
                    return await storage.put(path, _sftp_chunks(handle, size))


async def _sftp_chunks(handle, size: int) -> AsyncIterator[bytes]:
    sent = 0
    while True:
        chunk = await handle.read(CHUNK)
        if not chunk:
            return
        sent += len(chunk)
        if sent > size:
            raise TooLarge("the remote file grew while it was read")
        yield chunk


async def sftp_push(storage, caller, *, host: str, username: str, known_hosts: str, remote_root: str,
                    path: str, remote: str, password: str | None = None,
                    client_keys: list[str] | None = None, port: int = 22,
                    allow_private: bool = False) -> None:
    """Streams the stored file at `path` to the remote SFTP server. Needs `files:read`."""
    require(caller, "files:read")
    _need_host_key(known_hosts)
    if not password and not client_keys:
        raise Invalid("SFTP needs a password or client_keys")
    asyncssh = _import("asyncssh")
    remote_path = posixpath.join(remote_root, paths.clean_path(remote))
    address, alias = await _sftp_server(host, port, allow_private)
    async with asyncssh.connect(address, port=port, username=username, password=password,
                                client_keys=client_keys, known_hosts=known_hosts, **alias) as conn:
        async with conn.start_sftp_client() as sftp:
            async with sftp.open(remote_path, "wb") as handle:
                async for chunk in storage.open(FileRef(path)):
                    await handle.write(chunk)


def _smb_path(share_root: str, rel: str) -> str:
    """`\\\\server\\share\\folder\\name` for a client path under the share root."""
    return share_root.rstrip("\\") + "\\" + paths.clean_path(rel).replace("/", "\\")


async def smb_pull(storage, quotas: Quotas, caller, *, server: str, username: str, password: str,
                   share_root: str, remote: str, path: str, max_bytes: int,
                   allow_private: bool = False) -> FileRef:
    """Reads a remote SMB file into `Storage`. Needs `files:write`. The size is checked before any byte is read."""
    require(caller, "files:write")
    smbclient = _import("smbclient")
    if not password:
        raise Invalid("SMB needs a password")

    def read() -> bytes:
        address, root = _smb_server(server, share_root, allow_private)
        smbclient.register_session(address, username=username, password=password, encrypt=True)
        remote_path = _smb_path(root, remote)
        if smbclient.stat(remote_path).st_size > max_bytes:
            raise TooLarge(f"the remote file is bigger than {max_bytes} bytes")
        with smbclient.open_file(remote_path, mode="rb") as handle:
            data = handle.read(max_bytes + 1)
        if len(data) > max_bytes:
            raise TooLarge(f"the remote file is bigger than {max_bytes} bytes")
        return data

    data = await asyncio.to_thread(read)
    async with quotas.guard(storage, caller.tenant, len(data)):
        return await storage.put(path, data)


async def smb_push(storage, caller, *, server: str, username: str, password: str, share_root: str,
                   path: str, remote: str, allow_private: bool = False) -> None:
    """Writes the stored file at `path` to an SMB share. Needs `files:read`. The bytes are collected in memory first."""
    require(caller, "files:read")
    smbclient = _import("smbclient")
    if not password:
        raise Invalid("SMB needs a password")
    data = bytearray()
    async for chunk in storage.open(FileRef(path)):
        data += chunk

    def write() -> None:
        address, root = _smb_server(server, share_root, allow_private)
        smbclient.register_session(address, username=username, password=password, encrypt=True)
        with smbclient.open_file(_smb_path(root, remote), mode="wb") as handle:
            handle.write(bytes(data))

    await asyncio.to_thread(write)
