"""The certificate of `vector dev`. It is only for this computer."""

import datetime
import os
from pathlib import Path
from urllib.parse import urlsplit

from vector2 import _native
from vector2.core.errors import CliError
from vector2.config.private import check_home, private_folder, write_private

_VALID = datetime.timedelta(days=365)
_RENEW_AFTER = datetime.timedelta(days=300)


def dev_certificate(folder: Path) -> tuple[Path, Path]:
    """Certificate and key in `folder/.vector`, made when missing or old, or when
    others can read the key."""
    home = folder / ".vector"
    cert, key = home / "cert.pem", home / "key.pem"
    now = datetime.datetime.now(datetime.UTC)
    try:
        check_home(home)
        if cert.exists() and key.exists() and not _readable_by_others(key):
            made = datetime.datetime.fromtimestamp(cert.stat().st_mtime, datetime.UTC)
            if now - made < _RENEW_AFTER:
                return cert, key
        private_folder(folder)
        first, last = now - datetime.timedelta(days=1), now + _VALID
        texts = _native.dev_certificate(
            ["localhost", "127.0.0.1", "::1"],
            (first.year, first.month, first.day),
            (last.year, last.month, last.day),
        )
        for path, text in zip((cert, key), texts, strict=True):
            write_private(path, text)
    except OSError as error:
        raise CliError(f"cannot make a certificate in {home}: {error.strerror}") from error
    return cert, key


def _readable_by_others(key: Path) -> bool:
    if os.name != "posix" or key.stat().st_mode & 0o077 == 0:
        return False
    key.chmod(0o600)
    # A drive that keeps no modes, such as /mnt/c in WSL, still shows the old one. A new key is no
    # better there, and a browser would have to trust a new certificate at every start.
    return key.stat().st_mode & 0o077 == 0


def trusted_for(folder: Path, url: str) -> str | None:
    """The certificate of `vector dev`, when `url` is this computer."""
    cert = folder / ".vector" / "cert.pem"
    local = urlsplit(url).hostname in ("localhost", "127.0.0.1", "::1")
    try:
        check_home(cert.parent)
    except OSError:
        return None
    return str(cert) if local and cert.is_file() else None
