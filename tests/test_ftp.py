"""FTP and FTPS client: opt-in policy, FTPS by default, plain FTP refused in
release, path confinement under the configured root. The live test needs an
FTPS server and is skipped unless VECTOR_TEST_FTPS_HOST, VECTOR_TEST_FTPS_USER
and VECTOR_TEST_FTPS_PASSWORD are set (an explicit TLS server with a valid
certificate, such as vsftpd with ssl_enable=YES)."""

import os

import pytest

from vector2 import Forbidden, Invalid, StartupError
from vector2.files import ftp
from vector2.files.bridges import sftp_pull, sftp_push, smb_push
from vector2.files.ftp import FtpSettings

ON = FtpSettings(enabled=True)


def test_ftp_is_off_by_default() -> None:
    with pytest.raises(StartupError, match="FTP is off"):
        ftp.check(FtpSettings(), "dev")


def test_ftps_is_allowed_when_enabled_in_every_flavor() -> None:
    for flavor in ("dev", "uat", "release"):
        ftp.check(ON, flavor)


def test_plain_ftp_needs_an_explicit_opt_in() -> None:
    plain = FtpSettings(enabled=True, tls=False)
    with pytest.raises(StartupError, match="allow_plain"):
        ftp.check(plain, "dev")


def test_plain_ftp_with_opt_in_is_refused_in_release() -> None:
    plain = FtpSettings(enabled=True, tls=False, allow_plain=True)
    ftp.check(plain, "dev")
    with pytest.raises(StartupError, match="never allowed in release"):
        ftp.check(plain, "release")


def test_root_must_be_absolute_and_plain() -> None:
    with pytest.raises(StartupError):
        FtpSettings(root="data")
    with pytest.raises(StartupError):
        FtpSettings(root="/data/../etc")


def test_port_and_timeout_are_bounded() -> None:
    with pytest.raises(StartupError):
        FtpSettings(port=0)
    with pytest.raises(StartupError):
        FtpSettings(timeout=0)


def test_remote_paths_stay_under_the_root() -> None:
    assert ftp.remote_path("/data", "reports/q1.csv") == "/data/reports/q1.csv"
    assert ftp.remote_path("/", "a.txt") == "/a.txt"


@pytest.mark.parametrize("rel", ["../etc/passwd", "a/../../b", "/abs", ".hidden", "a\\b", ""])
def test_remote_paths_that_leave_the_root_are_refused(rel) -> None:
    with pytest.raises(Invalid):
        ftp.remote_path("/data", rel)


def test_reused_tls_session_class_exists() -> None:
    assert issubclass(ftp._ReuseTLS, ftp.ftplib.FTP_TLS)


def test_an_unknown_flavor_is_refused() -> None:
    with pytest.raises(StartupError, match="flavor"):
        ftp.check(ON, "prod")


class _Caller:
    def __init__(self, *permissions: str):
        self.tenant = "acme"
        self.permissions = permissions


async def test_pull_checks_permission_before_connecting() -> None:
    # Storage and quotas are None: the check must refuse before either is touched.
    with pytest.raises(Forbidden):
        await ftp.pull(ON, None, None, _Caller("files:read"), host="ftp.invalid", user="u", password="p",
                       remote="a.txt", path="a.txt", max_bytes=10, flavor="dev")


async def test_push_checks_permission_before_connecting() -> None:
    with pytest.raises(Forbidden):
        await ftp.push(ON, None, _Caller("files:write"), host="ftp.invalid", user="u", password="p",
                       path="a.txt", remote="a.txt", flavor="dev")


async def test_bridges_check_permission_before_connecting() -> None:
    with pytest.raises(Forbidden):
        await sftp_pull(None, None, _Caller("files:read"), host="sftp.invalid", username="u",
                        known_hosts="kh", remote_root="/", remote="a", path="a", password="p")
    with pytest.raises(Forbidden):
        await sftp_push(None, _Caller("files:write"), host="sftp.invalid", username="u", known_hosts="kh",
                        remote_root="/", path="a", remote="a", password="p")
    with pytest.raises(Forbidden):
        await smb_push(None, _Caller("files:write"), server="smb.invalid", username="u", password="p",
                       share_root="\\\\smb.invalid\\share", path="a", remote="a")


@pytest.mark.skipif(
    not all(os.environ.get(name) for name in
            ("VECTOR_TEST_FTPS_HOST", "VECTOR_TEST_FTPS_USER", "VECTOR_TEST_FTPS_PASSWORD")),
    reason="needs a live FTPS server (see the module docstring)",
)
def test_live_ftps_logs_in_and_lists_the_root() -> None:
    settings = FtpSettings(enabled=True, root="/")
    client = ftp.connect(settings, os.environ["VECTOR_TEST_FTPS_HOST"], os.environ["VECTOR_TEST_FTPS_USER"],
                         os.environ["VECTOR_TEST_FTPS_PASSWORD"], flavor="dev", allow_private=True)
    try:
        assert client.pwd().startswith("/")
        assert isinstance(ftp.listing(client, "/", "x"), list)
    finally:
        client.quit()
