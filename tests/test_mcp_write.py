import os
import sys
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier

import pytest

from vector2.devtools.mcp import write as mcp_write
from vector2.devtools.scaffold.new import new_unit

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="Linux directory descriptor writes")


def test_create_unit_matches_cli_templates(tmp_path):
    root, comparison = tmp_path / "project", tmp_path / "comparison"
    for folder in root, comparison:
        (folder / "features").mkdir(parents=True)
    result = mcp_write.create_unit(root, "stock_list")
    assert result["status"] == "created"
    assert "stock_list" not in str(result)
    expected = new_unit("stock_list", comparison)
    actual = root / "features" / "stock_list"
    assert {path.name for path in actual.iterdir()} == {path.name for path in expected}
    for path in expected:
        assert (actual / path.name).read_bytes() == path.read_bytes()


@pytest.mark.parametrize("name", [
    "", "class", "false", "../outside", "a/b", "a\\b", "up\nnext", "é", "a" * 65,
    ".env", "git", "vault", "api_key", "secret_backup", "production",
    "build", "dist", "vendor", "venv", "target", "node_modules",
])
def test_invalid_names_make_no_changes(tmp_path, name):
    features = tmp_path / "features"
    features.mkdir()
    with pytest.raises(ValueError, match="non-sensitive Python unit name"):
        mcp_write.create_unit(tmp_path, name)
    assert not list(features.iterdir())


def test_root_and_features_must_be_real_directories(tmp_path):
    project = tmp_path / "project"
    outside = tmp_path / "outside"
    project.mkdir()
    (outside / "features").mkdir(parents=True)
    (outside / "nested" / "features").mkdir(parents=True)
    alias = tmp_path / "alias"
    alias.symlink_to(outside, target_is_directory=True)
    for root in (project, alias, alias / "nested"):
        with pytest.raises(ValueError, match="real features"):
            mcp_write.create_unit(root, "orders")
    (project / "features").symlink_to(outside / "features", target_is_directory=True)
    with pytest.raises(ValueError, match="real features"):
        mcp_write.create_unit(project, "orders")
    assert not list((outside / "features").iterdir())
    assert not list((outside / "nested" / "features").iterdir())


def test_existing_targets_are_not_modified(tmp_path):
    features = tmp_path / "features"
    (features / "existing").mkdir(parents=True)
    existing = features / "existing" / "unit.py"
    existing.write_text("existing contents")
    fixed = tmp_path / "fixed"
    fixed.write_text("original contents")
    (features / "dangling").symlink_to(tmp_path / "missing")
    (features / "linked").symlink_to(fixed)
    os.link(fixed, features / "hardlinked")
    for name in ("existing", "dangling", "linked", "hardlinked"):
        with pytest.raises(ValueError, match="unused unit name"):
            mcp_write.create_unit(tmp_path, name)
    assert list(existing.parent.iterdir()) == [existing]
    assert existing.read_text() == "existing contents"
    assert fixed.read_text() == "original contents"
    assert not (tmp_path / "missing").exists()


def test_concurrent_creation_has_one_winner(tmp_path):
    (tmp_path / "features").mkdir()
    ready = Barrier(4, timeout=5)

    def attempt():
        ready.wait()
        try:
            return mcp_write.create_unit(tmp_path, "orders")["status"]
        except ValueError as error:
            assert "unused unit name" in str(error)
            return "exists"

    with ThreadPoolExecutor(max_workers=4) as executor:
        assert sorted(executor.map(lambda _: attempt(), range(4))) == ["created", "exists", "exists", "exists"]
    assert len(list((tmp_path / "features" / "orders").iterdir())) == 4


def test_replaced_features_is_refused_before_writing(tmp_path, monkeypatch):
    features, outside = tmp_path / "features", tmp_path / "outside"
    features.mkdir()
    outside.mkdir()
    mkdir = os.mkdir
    moved = tmp_path / "moved"

    def swap(path, mode=0o777, *, dir_fd=None):
        mkdir(path, mode, dir_fd=dir_fd)
        if path == "orders":
            features.rename(moved)
            features.symlink_to(outside, target_is_directory=True)

    monkeypatch.setattr(os, "mkdir", swap)
    with pytest.raises(ValueError, match="incomplete files"):
        mcp_write.create_unit(tmp_path, "orders")
    assert not list(outside.iterdir())
    assert not list((moved / "orders").iterdir())


def test_link_inserted_at_file_creation_is_not_followed(tmp_path, monkeypatch):
    unit = tmp_path / "features" / "orders"
    unit.parent.mkdir()
    outside = tmp_path / "private"
    original = "private contents"
    outside.write_text(original)
    open_file = os.open

    def insert_link(path, flags, mode=0o777, *, dir_fd=None):
        if path == "unit.py":
            (unit / path).symlink_to(outside)
        return open_file(path, flags, mode, dir_fd=dir_fd)

    monkeypatch.setattr(os, "open", insert_link)
    with pytest.raises(ValueError, match="incomplete files") as error:
        mcp_write.create_unit(tmp_path, "orders")
    assert "private" not in str(error.value)
    assert (unit / "unit.py").is_symlink()
    assert outside.read_text() == original
