"""Read and update only the project files managed by agent setup."""

import os
import stat
import sys
from contextlib import ExitStack, suppress
from pathlib import Path
from secrets import token_hex

from vector2.devtools.mcp.write import _open_directory, _project_directory

_PATHS = frozenset({
    ".mcp.json", ".claude/settings.json", "CLAUDE.md", ".codex/config.toml",
    ".codex/hooks.json", "AGENTS.md",
    ".github/copilot-instructions.md", ".github/hooks/vector.json",
})
_MAX_BYTES = 256 * 1024


def _validate_paths(paths) -> None:
    if len(paths) > len(_PATHS) or any(path not in _PATHS for path in paths):
        raise ValueError("Agent setup can only access its supported project files.")


def _parent(project, path, stack, root=None, created=None):
    directory = project
    parts = path.split("/")
    for index, name in enumerate(parts[:-1]):
        try:
            child = _open_directory(name, directory)
        except FileNotFoundError:
            if created is None:
                return None, parts[-1]
            _verify_parent(root, "/".join(parts[:index + 1]), directory)
            os.mkdir(name, mode=0o700, dir_fd=directory)
            info = os.stat(name, dir_fd=directory, follow_symlinks=False)
            created.append((directory, name, info))
            child = _open_directory(name, directory)
            if not os.path.samestat(info, os.fstat(child)):
                os.close(child)
                raise OSError("Agent setup directory changed.")
        stack.callback(os.close, child)
        directory = child
    return directory, parts[-1]


def _version(info):
    if info is None:
        return None
    return (info.st_dev, info.st_ino, info.st_mode, info.st_nlink, info.st_size,
            info.st_mtime_ns, info.st_ctime_ns)


def _check_file(info):
    if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
        raise ValueError("Agent setup files must be regular files without links.")
    if info.st_size > _MAX_BYTES:
        raise ValueError("Agent setup files must be at most 256 KiB.")


def _read(directory, name):
    if directory is None:
        return None, None
    try:
        info = os.stat(name, dir_fd=directory, follow_symlinks=False)
    except FileNotFoundError:
        return None, None
    _check_file(info)
    fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
    with os.fdopen(fd, "rb") as stream:
        if _version(os.fstat(fd)) != _version(info):
            raise OSError("Agent setup file changed while reading.")
        data = stream.read(_MAX_BYTES + 1)
        if (_version(os.fstat(fd)) != _version(info)
                or _version(os.stat(name, dir_fd=directory, follow_symlinks=False)) != _version(info)):
            raise OSError("Agent setup file changed while reading.")
    if len(data) > _MAX_BYTES:
        raise ValueError("Agent setup files must be at most 256 KiB.")
    try:
        return data.decode("utf-8"), info
    except UnicodeError:
        raise ValueError("Agent setup files must use UTF-8.") from None


def _encode(content):
    if len(content) > _MAX_BYTES:
        raise ValueError("Agent setup files must be at most 256 KiB.")
    try:
        data = content.encode("utf-8")
    except UnicodeError:
        raise ValueError("Agent setup files must use UTF-8.") from None
    if len(data) > _MAX_BYTES:
        raise ValueError("Agent setup files must be at most 256 KiB.")
    return data


def validate_contents(files: dict[str, str]) -> None:
    """Check that planned setup files use supported names and fit the UTF-8 size limit."""
    _validate_paths(files)
    for content in files.values():
        _encode(content)


def _remove_owned(directory, name, expected, remove=os.unlink):
    with suppress(OSError):
        current = os.stat(name, dir_fd=directory, follow_symlinks=False)
        if os.path.samestat(current, expected):
            remove(name, dir_fd=directory)


def _stage(directory, data, mode, stack):
    name = f".vector-agent-{token_hex(16)}"
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
    fd = os.open(name, flags, 0o600, dir_fd=directory)
    with os.fdopen(fd, "wb") as stream:
        stack.callback(_remove_owned, directory, name, os.fstat(fd))
        stream.write(data)
        stream.flush()
        os.fchmod(fd, mode)
        os.fsync(fd)
        return name, os.fstat(fd)


def _verify_parent(root, path, directory):
    with _project_directory(root) as project, ExitStack() as stack:
        current, _ = _parent(project, path, stack)
        if current is None or not os.path.samestat(os.fstat(current), os.fstat(directory)):
            raise OSError("Agent setup directory changed.")


def read_files(root: Path, paths: tuple[str, ...]) -> dict[str, str | None]:
    """Read bounded UTF-8 setup files from a Linux project and report missing files as None."""
    if sys.platform != "linux":
        raise ValueError("Run agent setup on Linux.")
    _validate_paths(paths)
    try:
        with _project_directory(root.absolute()) as project, ExitStack() as stack:
            return {path: _read(*_parent(project, path, stack))[0] for path in paths}
    except OSError:
        raise OSError("Could not read agent setup files. Check the project path and permissions.") from None


def _rollback(root, installed):
    for path, directory, name, expected, content, backup in reversed(installed):
        with suppress(OSError, ValueError):
            _verify_parent(root, path, directory)
            current, info = _read(directory, name)
            if (info is None or not os.path.samestat(info, expected) or current != content
                    or stat.S_IMODE(info.st_mode) != stat.S_IMODE(expected.st_mode)):
                continue
            if backup is None:
                os.unlink(name, dir_fd=directory)
            else:
                backup_name, backup_info, mode = backup
                entry = os.stat(backup_name, dir_fd=directory, follow_symlinks=False)
                if _version(entry) == _version(backup_info):
                    fd = os.open(backup_name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
                    try:
                        if _version(os.fstat(fd)) != _version(backup_info):
                            continue
                        os.fchmod(fd, mode)
                    finally:
                        os.close(fd)
                    os.replace(backup_name, name, src_dir_fd=directory, dst_dir_fd=directory)


def apply_files(root: Path, before: dict[str, str | None], after: dict[str, str]) -> None:
    """Stage and apply setup changes if the files still match the supplied preview."""
    if sys.platform != "linux":
        raise ValueError("Run agent setup on Linux.")
    _validate_paths(before.keys() | after.keys())
    if not after.keys() <= before.keys():
        raise ValueError("Read all agent setup files before updating them.")
    data = {path: _encode(content) for path, content in after.items() if content != before[path]}
    try:
        _apply(root.absolute(), before, after, data)
    except OSError:
        raise OSError("Could not update agent setup files. Review the project files before retrying.") from None


def _apply(root, before, after, data):
    from fcntl import LOCK_EX, LOCK_NB, flock

    created = []
    installed = []
    changes = []
    with _project_directory(root) as project, ExitStack() as directories:
        try:
            flock(project, LOCK_EX | LOCK_NB)
        except BlockingIOError:
            raise ValueError("Another agent setup is updating the project. Retry after it finishes.") from None
        snapshots = {}
        for path, expected in before.items():
            current, info = _read(*_parent(project, path, directories))
            if current != expected:
                raise ValueError("Agent setup files changed. Run the preview again.")
            snapshots[path] = info
        try:
            with ExitStack() as temporary:
                try:
                    for path, content in data.items():
                        directory, name = _parent(project, path, directories, root, created)
                        _verify_parent(root, path, directory)
                        info = snapshots[path]
                        mode = 0o600 if info is None else stat.S_IMODE(info.st_mode)
                        stage = _stage(directory, content, mode, temporary)
                        backup = None
                        if info is not None:
                            backup = (*_stage(directory, _encode(before[path]), 0o600, temporary), mode)
                        changes.append((path, directory, name, stage, backup))
                    for path in before.keys() - data.keys():
                        current, info = _read(*_parent(project, path, directories))
                        if current != before[path] or _version(info) != _version(snapshots[path]):
                            raise ValueError("Agent setup files changed. Run the preview again.")
                    for path, directory, name, (stage_name, staged), backup in changes:
                        _verify_parent(root, path, directory)
                        current, info = _read(directory, name)
                        if current != before[path] or _version(info) != _version(snapshots[path]):
                            raise ValueError("Agent setup files changed. Run the preview again.")
                        entry = os.stat(stage_name, dir_fd=directory, follow_symlinks=False)
                        if _version(entry) != _version(staged):
                            raise OSError("Staged agent setup file changed.")
                        if info is None:
                            os.link(stage_name, name, src_dir_fd=directory, dst_dir_fd=directory,
                                    follow_symlinks=False)
                        else:
                            os.replace(stage_name, name, src_dir_fd=directory, dst_dir_fd=directory)
                        installed.append((path, directory, name, staged, after[path], backup))
                        if info is None:
                            try:
                                os.unlink(stage_name, dir_fd=directory)
                            except OSError:
                                # Both names may still point to our staged inode.
                                # Undo publication before single-link rollback.
                                current = os.stat(name, dir_fd=directory, follow_symlinks=False)
                                if (current.st_nlink == 2 and os.path.samestat(staged, current)
                                        and current.st_mtime_ns == staged.st_mtime_ns
                                        and current.st_size == staged.st_size and current.st_mode == staged.st_mode):
                                    _remove_owned(directory, name, staged)
                                raise
                except (OSError, ValueError):
                    _rollback(root, installed)
                    raise
        except (OSError, ValueError):
            for directory, name, info in reversed(created):
                _remove_owned(directory, name, info, os.rmdir)
            raise
