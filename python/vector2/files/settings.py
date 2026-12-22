"""Settings of the file transfer add-on: quotas, WebDAV mount, resumable uploads
and FTP. Plain dataclasses. They are not read from vector.toml yet, so the app
builds them in code (see the report for the config gap)."""

import dataclasses

from vector2.core.errors import StartupError

GIB = 1024**3


@dataclasses.dataclass(frozen=True)
class FilesSettings:
    # Total bytes one tenant may keep.
    quota_bytes: int = 10 * GIB
    # The URL path where the WebDAV dispatcher is mounted.
    webdav_prefix: str = "/dav"
    # Largest resumable upload, and how many may be open per tenant. Keep this at or below
    # `storage.max_size` (default 50 MiB), or the final write fails after all bytes are staged.
    upload_max_bytes: int = 50 * 1024**2
    uploads_per_tenant: int = 16
    upload_ttl_seconds: int = 24 * 3600

    def __post_init__(self) -> None:
        if not 1 <= self.quota_bytes <= 1 << 50:
            raise StartupError("files.quota_bytes must be from 1 byte to 1 PiB")
        prefix = self.webdav_prefix
        if not prefix.startswith("/") or prefix.endswith("/") or any(c in prefix for c in "?#\\ "):
            raise StartupError("files.webdav_prefix must start with / and not end with /")
        if not 1 <= self.upload_max_bytes <= 1 << 40:
            raise StartupError("files.upload_max_bytes must be from 1 byte to 1 TiB")
        if not 1 <= self.uploads_per_tenant <= 256:
            raise StartupError("files.uploads_per_tenant must be from 1 to 256")
        if not 60 <= self.upload_ttl_seconds <= 7 * 24 * 3600:
            raise StartupError("files.upload_ttl_seconds must be from 60 to 604800")
