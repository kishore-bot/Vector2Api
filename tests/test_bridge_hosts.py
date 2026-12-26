"""Bridges and FTP refuse private hosts unless told, and connect to the checked address."""

import ftplib
import socket
import sys
import types

import pytest

from vector2 import Invalid
from vector2.files import bridges, ftp
from vector2.files.ftp import FtpSettings
from vector2.web.client import OutboundError

PUBLIC = "93.184.216.34"


class Caller:
    tenant = "acme"
    permissions = ("files:read", "files:write")


class Stop(Exception):
    pass


@pytest.fixture
def names(monkeypatch):
    """`files.example` is public, `files.internal` is private."""
    found = {"files.example": PUBLIC, "files.internal": "10.0.0.7"}

    def resolve(host, port, *args, **kwargs):
        return [(socket.AF_INET, socket.SOCK_STREAM, 0, "", (found.get(host, host), port))]

    monkeypatch.setattr(socket, "getaddrinfo", resolve)


@pytest.fixture
def seen(monkeypatch):
    """What the fake libraries were asked to connect to."""
    calls = []

    def connect(host, **kwargs):
        calls.append((host, kwargs.get("host_key_alias")))
        raise Stop

    def register_session(server, **kwargs):
        calls.append(("session", server))

    def open_file(path, mode):
        calls.append(("open", path))
        raise Stop

    monkeypatch.setitem(sys.modules, "asyncssh", types.SimpleNamespace(connect=connect))
    monkeypatch.setitem(sys.modules, "smbclient",
                        types.SimpleNamespace(register_session=register_session, open_file=open_file))
    return calls


class Empty:
    async def open(self, ref):
        yield b"x"


async def sftp(host, **more):
    await bridges.sftp_push(None, Caller(), host=host, username="u", password="p", known_hosts="kh",
                            remote_root="/", path="a", remote="a", **more)


async def smb(server, share_root, **more):
    await bridges.smb_push(Empty(), Caller(), server=server, username="u", password="p", share_root=share_root,
                           path="a", remote="a", **more)


@pytest.mark.parametrize("host", ["files.internal", "127.0.0.1", "169.254.169.254", "::1"])
async def test_a_private_host_is_refused(names, seen, host):
    with pytest.raises(OutboundError, match="allow_private=True"):
        await sftp(host)
    with pytest.raises(OutboundError, match="allow_private=True"):
        await smb(host, f"\\\\{host}\\share")
    with pytest.raises(OutboundError, match="allow_private=True"):
        ftp.connect(FtpSettings(enabled=True), host, "u", "p", flavor="dev")
    assert seen == []


async def test_sftp_connects_to_the_checked_address_and_keeps_the_name_for_the_host_key(names, seen):
    with pytest.raises(Stop):
        await sftp("files.example")
    with pytest.raises(Stop):
        await sftp("files.internal", allow_private=True)
    assert seen == [(PUBLIC, "files.example"), ("files.internal", None)]


async def test_smb_connects_to_the_checked_address(names, seen):
    with pytest.raises(Stop):
        await smb("files.example", "\\\\Files.Example\\share\\in")
    assert seen == [("session", PUBLIC), ("open", f"\\\\{PUBLIC}\\share\\in\\a")]
    for other in ("\\\\files.internal\\share", "files.example\\share", "\\\\files.example"):
        with pytest.raises(Invalid, match="share_root"):
            await smb("files.example", other)
    seen.clear()
    with pytest.raises(Stop):
        await smb("files.internal", "\\\\files.internal\\share", allow_private=True)
    assert seen == [("session", "files.internal"), ("open", "\\\\files.internal\\share\\a")]


def test_ftp_connects_to_the_checked_address_and_keeps_the_name_for_tls(names, monkeypatch):
    calls = []

    def connect(self, host, port, timeout):
        self.host = host
        calls.append(host)

    def login(self, user, password):
        calls.append(self.host)
        raise Stop

    monkeypatch.setattr(ftplib.FTP, "connect", connect)
    monkeypatch.setattr(ftplib.FTP_TLS, "login", login)
    monkeypatch.setattr(ftplib.FTP, "close", lambda self: None)
    with pytest.raises(Stop):
        ftp.connect(FtpSettings(enabled=True), "files.example", "u", "p", flavor="dev")
    assert calls == [PUBLIC, "files.example"]
