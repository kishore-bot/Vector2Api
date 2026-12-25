"""`.vector/`: files of this computer that nobody else may read."""

import errno
import os
import stat
from pathlib import Path


def check_home(home: Path) -> None:
    """Refuses a `.vector` that somebody else could steer: a link, or a folder of another user.
    This user, root and the owner of the project may own it: the last one can change the code
    anyway, as with a project folder in a container. Raises OSError. Windows is not checked."""
    if os.name != "posix":
        return
    try:
        found, project = os.lstat(home), os.stat(home.parent)
    except FileNotFoundError:
        return
    if stat.S_ISLNK(found.st_mode):
        raise OSError(errno.EPERM, f"{home} is a link. Make it a real folder of this project", str(home))
    if found.st_uid not in (os.geteuid(), 0, project.st_uid):
        raise OSError(errno.EPERM, f"{home} belongs to another user. Remove it, or change its owner", str(home))


def private_folder(project: Path, *parts: str) -> Path:
    """`project/.vector/...`, made when missing."""
    home = project / ".vector"
    check_home(home)
    if not (home / ".gitignore").exists():
        home.mkdir(mode=0o700, exist_ok=True)
        # Git must never see a key, also in a project without a .gitignore.
        (home / ".gitignore").write_text("*\n")
    folder = home.joinpath(*parts)
    folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    return folder


def write_private(path: Path, text: str) -> None:
    """Replaces `path` in one step. The new file is never readable by others,
    not even for a moment, and a crash leaves the old file or the new one, never
    none. The text is written to a sibling file first, then moved over `path`."""
    temp = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    temp.unlink(missing_ok=True)
    try:
        with os.fdopen(os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as file:
            file.write(text)
            file.flush()
            os.fsync(file.fileno())
        os.replace(temp, path)
    except BaseException:
        temp.unlink(missing_ok=True)
        raise
