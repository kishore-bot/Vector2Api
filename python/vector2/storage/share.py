"""Read-only share links: a file, the permission, and an expiry, signed with the
storage signing key. A share is not a `signed_url`: its signed message starts
with `share-v1`, so one kind of link never checks as the other.

Only the "read" permission exists. A write share needs a caller at the time of
use and is not built yet (see P51 in the report).
"""

import hmac
import re
from urllib.parse import parse_qs, quote, urlsplit

from vector2.core.errors import Forbidden
from vector2.storage import paths

TAG = "share-v1"
PERMISSIONS = ("read",)
_FIELDS = ["e", "m", "p", "s", "t"]


def _message(folder: str, path: str, expires: int, permission: str) -> bytes:
    return f"{TAG}\n{folder}\n{path}\n{expires}\n{permission}".encode()


def make_share(key: bytes, prefix: str, folder: str, path: str, expires: int, permission: str = "read") -> str:
    """`prefix?t=FOLDER&p=PATH&e=EXPIRES&m=PERMISSION&s=SIGNATURE`. The path must already be cleaned."""
    if permission not in PERMISSIONS:
        raise ValueError(f"share permission must be one of {PERMISSIONS}")
    signature = paths.sign(key, _message(folder, path, expires, permission))
    return f"{prefix}?t={folder}&p={quote(path, safe='/')}&e={expires}&m={permission}&s={signature}"


def read_share(key: bytes, prefix: str, link: str, now: float, permission: str = "read") -> tuple[str, str]:
    """Checks a share made by `make_share` and returns (tenant folder, path).
    Raises `Forbidden` when it is forged, changed, expired, or grants another permission."""
    if not isinstance(link, str) or len(link) > 2048:
        raise Forbidden("the share link is not valid")
    parts = urlsplit(link)
    if parts.path != prefix or parts.scheme or parts.netloc:
        raise Forbidden("the share link is not valid")
    fields = parse_qs(parts.query, keep_blank_values=True, strict_parsing=False)
    if sorted(fields) != _FIELDS or any(len(values) != 1 for values in fields.values()):
        raise Forbidden("the share link is not valid")
    folder, signature = fields["t"][0], fields["s"][0]
    granted, text = fields["m"][0], fields["e"][0]
    try:
        path = paths.clean_path(fields["p"][0])
    except Exception:
        raise Forbidden("the share link is not valid") from None
    if not paths.TENANT_FOLDER.fullmatch(folder) or not paths.SIGNATURE.fullmatch(signature):
        raise Forbidden("the share link is not valid")
    if not re.fullmatch(r"[0-9]{1,12}", text):
        raise Forbidden("the share link is not valid")
    expires = int(text)
    expected = paths.sign(key, _message(folder, path, expires, granted))
    if not hmac.compare_digest(expected.encode(), signature.encode()):
        raise Forbidden("the share link is not valid")
    if granted != permission:
        raise Forbidden("this share link does not allow that")
    if now >= expires:
        raise Forbidden("the share link has expired")
    return folder, path
