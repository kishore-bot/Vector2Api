"""Names and signatures of files: what a path may be, how a tenant becomes a
folder, and how signed links are made and checked. Nothing here touches disk."""

import hashlib
import hmac
import re
from urllib.parse import parse_qs, quote, urlsplit

from vector2.core.errors import Forbidden, Invalid

MAX_PATH_BYTES = 512
MAX_SEGMENT = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}")
TENANT_FOLDER = re.compile(r"[0-9a-f]{64}")
SIGNATURE = re.compile(r"[0-9a-f]{64}")


def clean_path(path: object) -> str:
    """A file path as the client may give it: folders and a name, joined with /.
    No absolute paths, no `..`, no `.` or hidden names, no backslash, no
    drive letter, no NUL or control character. Raises `Invalid` otherwise."""
    if not isinstance(path, str):
        raise Invalid("the file path must be text")
    if not path or len(path.encode()) > MAX_PATH_BYTES:
        raise Invalid(f"the file path needs 1 to {MAX_PATH_BYTES} bytes")
    if path.startswith("/") or "\\" in path or ":" in path:
        raise Invalid("the file path must be relative and use / between folders")
    for part in path.split("/"):
        # A leading dot refuses ".", "..", and hidden names. Empty parts are refused too.
        if not MAX_SEGMENT.fullmatch(part):
            raise Invalid(f"the file name {part!r} is not allowed. Use letters, digits, _, - and . (not first)")
    return path


def tenant_folder(tenant: str) -> str:
    """The first folder of every file of a tenant. A hash, so a tenant name
    with odd characters or a great length never reaches the disk."""
    return hashlib.sha256(tenant.encode()).hexdigest()


def link_message(prefix: str, folder: str, path: str, expires: int) -> bytes:
    """What the signature covers. Each part is fixed-format, so no two
    different links give the same message."""
    return f"{prefix}\n{folder}\n{path}\n{expires}".encode()


def sign(key: bytes, message: bytes) -> str:
    return hmac.new(key, message, hashlib.sha256).hexdigest()


def make_link(key: bytes, prefix: str, folder: str, path: str, expires: int) -> str:
    """`prefix?t=FOLDER&p=PATH&e=EXPIRES&s=SIGNATURE`, with the path cleaned first."""
    signature = sign(key, link_message(prefix, folder, path, expires))
    return f"{prefix}?t={folder}&p={quote(path, safe='/')}&e={expires}&s={signature}"


def read_link(key: bytes, prefix: str, link: str, now: float) -> tuple[str, str]:
    """Checks a link made by `make_link` and returns (tenant folder, path).
    Raises `Forbidden` when it is forged, changed or expired. The comparison
    takes the same time wherever the difference is."""
    if not isinstance(link, str) or len(link) > 2048:
        raise Forbidden("the link is not valid")
    parts = urlsplit(link)
    if parts.path != prefix or parts.scheme or parts.netloc:
        raise Forbidden("the link is not valid")
    fields = parse_qs(parts.query, keep_blank_values=True, strict_parsing=False)
    if sorted(fields) != ["e", "p", "s", "t"] or any(len(values) != 1 for values in fields.values()):
        raise Forbidden("the link is not valid")
    # parse_qs has already decoded the query once; the path is checked again.
    folder, signature, text = fields["t"][0], fields["s"][0], fields["e"][0]
    try:
        path = clean_path(fields["p"][0])
    except Invalid:
        raise Forbidden("the link is not valid") from None
    if not TENANT_FOLDER.fullmatch(folder) or not SIGNATURE.fullmatch(signature):
        raise Forbidden("the link is not valid")
    if not re.fullmatch(r"[0-9]{1,12}", text):
        raise Forbidden("the link is not valid")
    expires = int(text)
    expected = sign(key, link_message(prefix, folder, path, expires))
    if not hmac.compare_digest(expected.encode(), signature.encode()):
        raise Forbidden("the link is not valid")
    if now >= expires:
        raise Forbidden("the link has expired")
    return folder, path
