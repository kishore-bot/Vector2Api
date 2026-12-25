"""Write offline API descriptions without loading application resources."""

import os
import tempfile
from pathlib import Path

from vector2.api.export import export_files
from vector2.core.errors import CliError


def write_export(app, kind: str, destination: Path) -> list[Path]:
    """Write a description file or a Bruno folder and return written paths."""
    files = export_files(app, kind, destination)
    for path in files:
        if path.is_symlink() or any(parent.is_symlink() for parent in path.parents):
            raise CliError("Choose an export path without symbolic links.")
        if path.exists() and not path.is_file():
            raise CliError("Choose an export path that is a regular file.")
    for path, content in sorted(files.items()):
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            if path.is_file() and path.stat().st_size == len(content) and path.read_bytes() == content:
                continue
            fd, name = tempfile.mkstemp(dir=path.parent, prefix=".vector-export-")
            staged = Path(name)
            try:
                with os.fdopen(fd, "wb") as file:
                    file.write(content)
                os.replace(staged, path)
            finally:
                staged.unlink(missing_ok=True)
        except OSError as error:
            raise CliError(f"Cannot write the API export. {error.strerror}") from None
    return sorted(files)
