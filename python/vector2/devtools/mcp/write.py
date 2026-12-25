"""Generate new unit source for a local MCP caller with write permission."""

import keyword
import os
import re
import sys
from contextlib import contextmanager
from pathlib import Path

from vector2.devtools.scaffold.new import MODELS_PY, SCHEMAS_PY, UNIT_PY, class_name
from vector2.devtools.mcp.project import _SKIP, _private_name

_SENSITIVE_NAME = re.compile(
    r"(?:^|_)(?:secrets?|credentials?|passwords?|passwd|tokens?|vault|"
    r"api_?keys?|access_?keys?|private_?keys?|env|git|ssh|aws|"
    r"guard|permissions?|prod(?:uction)?)(?:_|$)"
)
_FILES = (("__init__.py", ""), ("models.py", MODELS_PY),
          ("schemas.py", SCHEMAS_PY), ("unit.py", UNIT_PY))


def validate_name(name: str) -> None:
    """Reject names that could escape the generated feature or touch protected files."""
    if (not isinstance(name, str) or not re.fullmatch(r"[a-z][a-z0-9_]{0,63}", name)
            or keyword.iskeyword(name) or keyword.iskeyword(class_name(name))
            or _SENSITIVE_NAME.search(name) or _private_name(name) or name in _SKIP):
        raise ValueError("Choose a non-sensitive Python unit name in lowercase letters, digits and underscores.")


def create_unit(root: Path, name: str) -> dict:
    """Create the fixed templates in one fresh features directory on Linux."""
    validate_name(name)
    if sys.platform != "linux":
        raise ValueError("Start the MCP server on Linux to generate unit source.")

    created = False
    try:
        root = root.absolute()
        with _project_directory(root) as project, _directory("features", project) as features:
            _verify_parent(root, project, features)
            os.mkdir(name, mode=0o700, dir_fd=features)
            created = True
            expected = os.stat(name, dir_fd=features, follow_symlinks=False)
            with _directory(name, features) as unit:
                info = os.fstat(unit)
                if (not os.path.samestat(info, expected) or info.st_uid != os.geteuid()
                        or info.st_mode & 0o077):
                    raise OSError("Unit directory changed")
                with os.scandir(unit) as entries:
                    if next(entries, None) is not None:
                        raise OSError("Unit directory is no longer empty")
                for filename, template in _FILES:
                    _verify_unit(root, project, features, name, info)
                    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
                    fd = os.open(filename, flags, 0o644, dir_fd=unit)
                    with os.fdopen(fd, "w", encoding="utf-8") as stream:
                        stream.write(template.replace("CLASS", class_name(name)))
                _verify_unit(root, project, features, name, info)
    except OSError as error:
        if created:
            raise ValueError("Unit generation stopped. Review the new directory for incomplete files.") from None
        if isinstance(error, FileExistsError):
            raise ValueError("Choose an unused unit name inside features.") from None
        raise ValueError("Choose a writable project with a real features directory.") from None

    return {"status": "created", "guidance": "Review the generated source and register the unit in your app."}


def _open_directory(name: str, parent: int | None = None) -> int:
    return os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)


@contextmanager
def _directory(name: str, parent: int):
    fd = _open_directory(name, parent)
    try:
        yield fd
    finally:
        os.close(fd)


@contextmanager
def _project_directory(root: Path):
    if ".." in root.parts:
        raise OSError("Project root contains parent traversal")
    # Opening one component at a time also rejects symlinks above the project.
    fd = _open_directory("/")
    try:
        for part in root.parts[1:]:
            child = _open_directory(part, fd)
            os.close(fd)
            fd = child
        yield fd
    finally:
        os.close(fd)


def _verify_parent(root: Path, project: int, features: int) -> None:
    with _project_directory(root) as current:
        if not os.path.samestat(os.fstat(project), os.fstat(current)):
            raise OSError("Project directory changed")
    info = os.stat("features", dir_fd=project, follow_symlinks=False)
    if not os.path.samestat(os.fstat(features), info):
        raise OSError("Features directory changed")


def _verify_unit(root: Path, project: int, features: int, name: str, expected: os.stat_result) -> None:
    _verify_parent(root, project, features)
    if not os.path.samestat(expected, os.stat(name, dir_fd=features, follow_symlinks=False)):
        raise OSError("Unit directory changed")
