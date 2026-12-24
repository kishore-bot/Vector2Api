"""What the cloud providers share: the SDK imports, the names of objects, the
check for a missing object, and the listing rules that match local disk.

The SDKs are optional extras (`vector2api[s3]`, `vector2api[gcs]`, `vector2api[azure]`).
They are imported when a backend is made, never when this module loads, so an
app that keeps its files on local disk needs none of them.
"""

import importlib
import importlib.util
from collections.abc import Iterable
from types import ModuleType

from vector2.core.errors import Invalid, StartupError
from vector2.storage.port import Key

# Bytes per read from a download, and the size of an upload part. S3 needs at
# least 5 MiB for every part but the last, so parts are 8 MiB.
CHUNK = 64 * 1024
PART = 8 * 1024 * 1024


def sdk(name: str, extra: str) -> ModuleType:
    """The SDK module `name`. Without it, a StartupError says which extra to install."""
    try:
        return importlib.import_module(name)
    except ImportError as error:
        raise StartupError(
            f"[storage] needs the package {name!r}. Install it with: pip install 'vector2api[{extra}]'"
        ) from error


def has_module(name: str) -> bool:
    """Whether the SDK `name` can be imported. A missing parent package counts as missing."""
    try:
        return importlib.util.find_spec(name) is not None
    except (ImportError, ValueError):
        return False


def is_missing(error: BaseException) -> bool:
    """Whether an SDK error means that the object is not there. It reads the
    status or the error code, so it works for every SDK without importing it."""
    response = getattr(error, "response", None)
    if isinstance(response, dict):  # botocore: {"Error": {"Code": ...}, "ResponseMetadata": {...}}
        code = str(response.get("Error", {}).get("Code", ""))
        status = response.get("ResponseMetadata", {}).get("HTTPStatusCode")
        return code in ("404", "NoSuchKey", "NotFound") or status == 404
    # Azure errors carry status_code; google-api-core errors carry code.
    return getattr(error, "status_code", None) == 404 or getattr(error, "code", None) == 404


def key_name(prefix: str, key: Key) -> str:
    """The object name of a key: the bucket prefix, then the tenant folder and the
    path parts, joined with /. Key parts never hold a /, so a name is unambiguous."""
    return "/".join(part for part in (prefix, *key) if part)


def collect(names: Iterable[str], base: str, folder: Key, limit: int) -> list[Key]:
    """The keys of the object names that start with `base` (the object name of
    `folder` and a /). Hidden names (any part that starts with a dot) and empty
    parts are skipped, as local disk does. More than `limit` files raises `Invalid`.
    `names` may be a lazy iterator: the listing stops at the limit."""
    found: list[Key] = []
    for name in names:
        if not name.startswith(base):
            continue
        parts = name[len(base):].split("/")
        if any(not part or part.startswith(".") for part in parts):
            continue
        if len(found) >= limit:
            raise Invalid(f"a folder holds more than {limit} files. List it in parts")
        found.append((*folder, *parts))
    return found
