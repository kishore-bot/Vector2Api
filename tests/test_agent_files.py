"""File boundaries and failure behavior for local agent setup."""

import os
import stat
import sys

import pytest

from vector2.cli import agent_files

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="Agent setup uses Linux file descriptors")


def test_read_and_apply_preserve_project_files(tmp_path):
    existing = tmp_path / ".mcp.json"
    existing.write_bytes(b'{"user":true}\r\n')
    existing.chmod(0o640)
    other = tmp_path / "unrelated.json"
    other.write_text("keep")
    paths = (".mcp.json", ".github/hooks/vector.json")
    before = agent_files.read_files(tmp_path, paths)
    assert before == {paths[0]: '{"user":true}\r\n', paths[1]: None}
    assert not (tmp_path / ".github").exists()

    after = {paths[0]: '{"user":true,"vector":true}\r\n', paths[1]: '{"hooks":{}}\n'}
    agent_files.apply_files(tmp_path, before, after)
    assert agent_files.read_files(tmp_path, paths) == after
    assert existing.read_bytes() == after[paths[0]].encode()
    assert stat.S_IMODE(existing.stat().st_mode) == 0o640
    assert stat.S_IMODE((tmp_path / paths[1]).stat().st_mode) == 0o600
    assert other.read_text() == "keep"
    assert list(tmp_path.rglob(".vector-agent-*")) == []

    inode = existing.stat().st_ino
    agent_files.apply_files(tmp_path, after, after)
    assert existing.stat().st_ino == inode


@pytest.mark.parametrize("path", ["../AGENTS.md", ".github/AGENTS.md", "vector.toml", "/AGENTS.md"])
def test_setup_rejects_paths_outside_allowlist(tmp_path, path):
    with pytest.raises(ValueError, match="supported project files"):
        agent_files.read_files(tmp_path, (path,))
    with pytest.raises(ValueError, match="supported project files"):
        agent_files.apply_files(tmp_path, {path: None}, {path: "new"})
    assert list(tmp_path.iterdir()) == []


@pytest.mark.parametrize("link_type", ["symlink", "hardlink", "parent", "ancestor", "fifo"])
def test_setup_refuses_unsafe_entries(tmp_path, link_type):
    project = tmp_path / "project"
    project.mkdir()
    other = tmp_path / "other"
    other.mkdir()
    original = other / "config.toml"
    original.write_text("caller contents")
    codex = project / ".codex"
    if link_type == "parent":
        codex.symlink_to(other, target_is_directory=True)
    elif link_type == "ancestor":
        (other / "nested").mkdir()
        (tmp_path / "alias").symlink_to(other, target_is_directory=True)
        project = tmp_path / "alias" / "nested"
    else:
        codex.mkdir()
        target = codex / original.name
        if link_type == "symlink":
            target.symlink_to(original)
        elif link_type == "hardlink":
            os.link(original, target)
        else:
            os.mkfifo(target)

    path = ".codex/config.toml"
    with pytest.raises((OSError, ValueError)):
        agent_files.read_files(project, (path,))
    with pytest.raises((OSError, ValueError)):
        agent_files.apply_files(project, {path: None}, {path: "generated"})
    assert original.read_text() == "caller contents"


def test_setup_bounds_bytes_and_hides_invalid_content(tmp_path):
    path = "AGENTS.md"
    target = tmp_path / path
    target.write_bytes(b"private-value\xff")
    with pytest.raises(ValueError, match="UTF-8") as error:
        agent_files.read_files(tmp_path, (path,))
    assert "private-value" not in str(error.value)
    assert error.value.__suppress_context__

    content = "é" * (128 * 1024)
    target.write_bytes(content.encode())
    assert agent_files.read_files(tmp_path, (path,)) == {path: content}
    agent_files.validate_contents({path: content})
    with pytest.raises(ValueError, match="256 KiB"):
        agent_files.validate_contents({path: content + "x"})
    with pytest.raises(ValueError, match="256 KiB"):
        agent_files.apply_files(tmp_path, {path: content}, {path: content + "x"})
    with target.open("ab") as stream:
        stream.write(b"x")
    with pytest.raises(ValueError, match="256 KiB"):
        agent_files.read_files(tmp_path, (path,))


def test_setup_rejects_stale_input_before_creating_files(tmp_path):
    path = "AGENTS.md"
    target = tmp_path / path
    target.write_text("original")
    new = ".github/hooks/vector.json"
    before = agent_files.read_files(tmp_path, (new, path))
    target.write_text("external edit")
    with pytest.raises(ValueError, match="changed"):
        agent_files.apply_files(tmp_path, before, {new: "new", path: "updated"})
    assert target.read_text() == "external edit"
    assert not (tmp_path / ".github").exists()


def test_setup_fails_promptly_when_another_writer_has_the_lock(tmp_path):
    from fcntl import LOCK_EX, flock

    fd = os.open(tmp_path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        flock(fd, LOCK_EX)
        with pytest.raises(ValueError, match="Another agent setup"):
            agent_files.apply_files(tmp_path, {"AGENTS.md": None}, {"AGENTS.md": "new"})
    finally:
        os.close(fd)
    assert list(tmp_path.iterdir()) == []


def test_failed_stage_unlink_rolls_back_new_destination(tmp_path, monkeypatch):
    unlink = os.unlink

    def interrupted(name, **kwargs):
        if name.startswith(".vector-agent-"):
            raise OSError
        unlink(name, **kwargs)

    monkeypatch.setattr(agent_files.os, "unlink", interrupted)
    with pytest.raises(OSError):
        agent_files.apply_files(tmp_path, {"CLAUDE.md": None}, {"CLAUDE.md": "generated"})
    assert not list(tmp_path.iterdir())


@pytest.mark.parametrize("caller_edits", [False, True])
def test_failed_update_rolls_back_own_files(tmp_path, monkeypatch, caller_edits):
    new, first, last = ".github/hooks/vector.json", "AGENTS.md", "CLAUDE.md"
    first_file = tmp_path / first
    first_file.write_text("original first")
    first_file.chmod(0o640)
    (tmp_path / last).write_text("original last")
    before = agent_files.read_files(tmp_path, (new, first, last))
    replace = os.replace

    def fail_last(source, dest, **kwargs):
        if dest == last:
            if caller_edits:
                first_file.write_text("caller edit")
            raise OSError("hidden value")
        replace(source, dest, **kwargs)

    monkeypatch.setattr(agent_files.os, "replace", fail_last)
    with pytest.raises(OSError, match="Review the project files") as error:
        agent_files.apply_files(tmp_path, before, {new: "new", first: "changed", last: "changed"})
    assert "hidden value" not in str(error.value)
    assert first_file.read_text() == ("caller edit" if caller_edits else "original first")
    assert stat.S_IMODE(first_file.stat().st_mode) == 0o640
    assert (tmp_path / last).read_text() == "original last"
    assert not (tmp_path / ".github").exists()
    assert list(tmp_path.rglob(".vector-agent-*")) == []
