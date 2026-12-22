"""`[files]` in vector.toml: which file routes are served, quotas, the WebDAV and
upload addresses, and the upload limits. Each route is off until its flag is true.

- `webdav`: WebDAV class 1 under `webdav_prefix`.
- `resumable`: tus 1.0.0 uploads under `uploads_prefix`.
- `links`: signed download links and share links under `[storage] link_prefix`.

An app with none of them set adds no route and no work (see vector2.files.routes)."""

import dataclasses

from vector2.core.errors import StartupError

GIB = 1024**3


def _check_prefix(name: str, prefix: str) -> None:
    if not prefix.startswith("/") or prefix.endswith("/") or any(c in prefix for c in "?#\\ "):
        raise StartupError(f"files.{name} must start with / and not end with /")


@dataclasses.dataclass(frozen=True)
class FilesSettings:
    webdav: bool = False
    resumable: bool = False
    links: bool = False
    # Total bytes one tenant may keep. Shared by WebDAV and uploads.
    quota_bytes: int = 10 * GIB
    # The URL path where the WebDAV routes are served.
    webdav_prefix: str = "/dav"
    # The URL path where the tus routes are served.
    uploads_prefix: str = "/uploads"
    # Largest resumable upload, and how many may be open per tenant. Keep this at or below
    # `storage.max_size` (default 50 MiB), or the final write fails after all bytes are staged.
    upload_max_bytes: int = 50 * 1024**2
    uploads_per_tenant: int = 16
    upload_ttl_seconds: int = 24 * 3600

    def __post_init__(self) -> None:
        if not 1 <= self.quota_bytes <= 1 << 50:
            raise StartupError("files.quota_bytes must be from 1 byte to 1 PiB")
        _check_prefix("webdav_prefix", self.webdav_prefix)
        _check_prefix("uploads_prefix", self.uploads_prefix)
        if not 1 <= self.upload_max_bytes <= 1 << 40:
            raise StartupError("files.upload_max_bytes must be from 1 byte to 1 TiB")
        if not 1 <= self.uploads_per_tenant <= 256:
            raise StartupError("files.uploads_per_tenant must be from 1 to 256")
        if not 60 <= self.upload_ttl_seconds <= 7 * 24 * 3600:
            raise StartupError("files.upload_ttl_seconds must be from 60 to 604800")
