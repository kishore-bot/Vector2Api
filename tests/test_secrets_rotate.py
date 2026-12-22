"""`vector secrets rotate` and `retire`: new key, old keys kept for reading, safe writes."""

import base64
import os
import stat

import pytest

from vector2 import StartupError, _native
from vector2.cli.main import main
from vector2.config import vault as vault_module
from vector2.config.vault import Vault, _decode_key, key_id

VALUE = "rotate-me/value+ümlaut"
SECRET = "shop.api_key"


@pytest.fixture
def folder(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    for name in ("VECTOR_FLAVOR", "VECTOR_KEY_FILE"):
        monkeypatch.delenv(name, raising=False)
    return tmp_path


def make(folder, flavor="dev", value=VALUE) -> Vault:
    vault = Vault(folder, flavor)
    vault.init()
    vault.set(SECRET, value)
    return vault


def current_id(vault: Vault) -> str:
    return key_id(_decode_key(vault.key_file().read_text()))


def test_rotate_seals_with_a_new_key_and_keeps_the_old_one(folder):
    vault = make(folder)
    old_id = current_id(vault)
    path, count = Vault(folder, "dev").rotate()
    assert path == vault.key_file() and count == 1
    assert current_id(Vault(folder, "dev")) != old_id
    text = (folder / "secrets.toml").read_text()
    assert f"v2:{current_id(Vault(folder, 'dev'))}:" in text
    assert VALUE not in text
    # The old key is kept, so that a copy of the old file still opens.
    assert [key_id(k) for k in Vault(folder, "dev").retired_keys()] == [old_id]
    assert Vault(folder, "dev").get(SECRET) == VALUE


def test_an_old_copy_of_the_file_still_opens_until_retired(folder):
    vault = make(folder)
    before = (folder / "secrets.toml").read_text()  # sealed with the old key
    Vault(folder, "dev").rotate()
    (folder / "secrets.toml").write_text(before)  # as a colleague's older copy
    assert Vault(folder, "dev").get(SECRET) == VALUE
    assert vault.retired_path().exists()


def test_retire_refuses_while_an_older_value_remains(folder):
    make(folder)
    before = (folder / "secrets.toml").read_text()
    Vault(folder, "dev").rotate()
    (folder / "secrets.toml").write_text(before)
    with pytest.raises(StartupError, match="still sealed with an older key"):
        Vault(folder, "dev").retire()
    assert Vault(folder, "dev").retired_path().exists()  # nothing was removed
    assert Vault(folder, "dev").get(SECRET) == VALUE


def test_retire_removes_old_keys_once_everything_is_new(folder):
    make(folder)
    Vault(folder, "dev").rotate()
    vault = Vault(folder, "dev")
    assert len(vault.retired_keys()) == 1
    assert vault.retire() == 1
    assert not vault.retired_path().exists()
    assert Vault(folder, "dev").get(SECRET) == VALUE


def test_a_second_rotation_keeps_both_old_keys_until_retire(folder):
    make(folder)
    Vault(folder, "dev").rotate()
    Vault(folder, "dev").rotate()
    vault = Vault(folder, "dev")
    assert len(vault.retired_keys()) == 2
    assert vault.get(SECRET) == VALUE
    assert vault.retire() == 2


def test_rotation_has_a_limit_on_kept_keys(folder, monkeypatch):
    make(folder)
    for _ in range(vault_module._RETIRED_LIMIT):
        Vault(folder, "dev").rotate()
    before = (folder / "secrets.toml").read_text()
    with pytest.raises(StartupError, match="Run `vector secrets retire` first"):
        Vault(folder, "dev").rotate()
    assert (folder / "secrets.toml").read_text() == before  # nothing was changed


def test_old_v1_values_still_open_with_the_current_key(folder):
    vault = make(folder)
    # The same key, but the old format that names no key.
    key = _decode_key(vault.key_file().read_text())
    sealed = bytes(_native.seal(key, VALUE, f"dev/{SECRET}"))
    old_style = "v1:" + base64.b64encode(sealed).decode()
    (folder / "secrets.toml").write_text(f'[dev]\n"{SECRET}" = "{old_style}"\n')
    assert Vault(folder, "dev").get(SECRET) == VALUE


def test_rotate_leaves_no_temporary_files_and_private_keys(folder):
    make(folder)
    Vault(folder, "dev").rotate()
    names = sorted(p.name for p in (folder / ".vector" / "keys").iterdir())
    assert names == ["dev.key", "dev.retired"]
    if os.name == "posix":
        for name in names:
            mode = stat.S_IMODE((folder / ".vector" / "keys" / name).stat().st_mode)
            assert mode == 0o600


def test_a_failed_rotation_keeps_the_old_key_readable(folder, monkeypatch):
    vault = make(folder)
    before = (folder / "secrets.toml").read_text()

    def broken(*args, **kwargs):
        raise OSError(28, "disk full")

    monkeypatch.setattr(vault_module, "write_private", broken)
    with pytest.raises(StartupError, match="cannot write"):
        Vault(folder, "dev").rotate()
    assert (folder / "secrets.toml").read_text() == before
    assert Vault(folder, "dev").get(SECRET) == VALUE
    assert vault.key_file().exists()


def test_the_command_never_prints_the_value(folder, capsys):
    make(folder)
    assert main(["secrets", "rotate", "--flavor", "dev", "--app", str(folder / "app.py")]) == 0
    out, err = capsys.readouterr()
    assert VALUE not in out and VALUE not in err
    assert "sealed 1 secret(s) again" in out
    assert main(["secrets", "retire", "--flavor", "dev", "--app", str(folder / "app.py")]) == 0
    out, err = capsys.readouterr()
    assert "removed 1 old key(s)" in out and VALUE not in out + err


def test_a_broken_key_error_never_shows_the_value(folder):
    make(folder)
    Vault(folder, "dev").rotate()
    (folder / ".vector" / "keys" / "dev.retired").write_text("not a key\n")
    with pytest.raises(StartupError) as caught:
        Vault(folder, "dev").retired_keys()
    assert VALUE not in str(caught.value)
