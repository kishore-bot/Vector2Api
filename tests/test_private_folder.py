"""A `.vector` that somebody else could steer is refused, and an open dev key is replaced."""

import os

import pytest

from vector2.api.certificate import dev_certificate, trusted_for
from vector2.config.private import private_folder
from vector2.core.errors import CliError

pytestmark = pytest.mark.skipif(os.name != "posix", reason="owners and file modes of POSIX")


def test_a_linked_folder_is_refused(tmp_path):
    elsewhere, project = tmp_path / "elsewhere", tmp_path / "project"
    elsewhere.mkdir()
    project.mkdir()
    (project / ".vector").symlink_to(elsewhere)
    with pytest.raises(OSError, match="is a link"):
        private_folder(project, "keys")
    with pytest.raises(CliError, match="is a link"):
        dev_certificate(project)
    assert list(elsewhere.iterdir()) == []


@pytest.mark.skipif(os.name != "posix" or os.geteuid() != 0, reason="only root can give a folder away")
def test_a_folder_of_another_user_is_refused(tmp_path):
    cert, _ = dev_certificate(tmp_path)
    assert trusted_for(tmp_path, "https://localhost:1") == str(cert)
    os.chown(tmp_path / ".vector", 12345, 12345)
    with pytest.raises(CliError, match="another user"):
        dev_certificate(tmp_path)
    with pytest.raises(OSError, match="another user"):
        private_folder(tmp_path)
    assert trusted_for(tmp_path, "https://localhost:1") is None
    # The owner of the whole project may own it, as when a container runs as root.
    os.chown(tmp_path, 12345, 12345)
    assert dev_certificate(tmp_path)[0] == cert


def test_a_drive_without_modes_keeps_its_key(tmp_path, monkeypatch):
    _, key = dev_certificate(tmp_path)
    first = key.read_text()
    key.chmod(0o777)
    monkeypatch.setattr(type(key), "chmod", lambda self, mode: None)
    dev_certificate(tmp_path)
    assert key.read_text() == first


def test_a_key_that_others_can_read_is_made_new(tmp_path):
    cert, key = dev_certificate(tmp_path)
    first = key.read_text()
    assert dev_certificate(tmp_path) == (cert, key) and key.read_text() == first
    key.chmod(0o644)
    dev_certificate(tmp_path)
    assert key.read_text() != first and key.stat().st_mode & 0o777 == 0o600

