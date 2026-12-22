"""`.vector/`: files of this computer that nobody else may read."""

import os
from pathlib import Path


def private_folder(project: Path, *parts: str) -> Path:
    """`project/.vector/...`, made when missing."""
    home = project / ".vector"
    if not (home / ".gitignore").exists():
        home.mkdir(mode=0o700, exist_ok=True)
        # Git must never see a key, also in a project without a .gitignore.
        (home / ".gitignore").write_text("*\n")
    folder = home.joinpath(*parts)
    folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    return folder


def write_private(path: Path, text: str) -> None:
    """Replaces `path`. The new file is never readable by others, not even for
    a moment."""
    path.unlink(missing_ok=True)
    with open(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as file:
        file.write(text)
