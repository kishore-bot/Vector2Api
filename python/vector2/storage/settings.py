"""`[storage]` in vector.toml: where files are kept, and how big and how long.

Cloud providers (`s3`, `gcs`, `azure`) keep their credentials in the vault as
`Secret` fields, or use the provider's own identity when none is given. A
secret in vector.toml is refused by the config reader itself.
"""

import dataclasses
import re
from pathlib import Path
from typing import Literal

from vector2.config.secret import Secret

# A signing key shorter than this is easy to guess.
MIN_KEY_BYTES = 32
MAX_FILE_BYTES = 10 * 1024**3
MAX_LINK_SECONDS = 7 * 24 * 3600
PROVIDERS = ("local", "s3", "gcs", "azure")
BUCKET = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{1,254}")
PREFIX = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_./-]{0,200}")
# The cloud fields each provider uses. Any other one set is a mistake.
CLOUD_FIELDS = {
    "local": frozenset(),
    "s3": frozenset({"bucket", "prefix", "endpoint", "region", "access_key", "secret_key"}),
    "gcs": frozenset({"bucket", "prefix", "endpoint", "credential", "project"}),
    "azure": frozenset({"bucket", "prefix", "endpoint", "credential"}),
}


@dataclasses.dataclass(frozen=True)
class StorageSettings:
    """`[storage]`. Sizes are in bytes, times in seconds. The signing key and the
    cloud keys come from the vault: `vector secrets set storage.access_key`."""

    provider: Literal["local", "s3", "gcs", "azure"] = "local"
    # Folder for local files, relative to the project folder.
    path: str = ".vector/files"
    max_size: int = 50 * 1024 * 1024
    max_link_seconds: int = 3600
    # The address of signed links and share links, without a trailing /. `[files] links = true`
    # serves it: a link is `/files?t=...` and a share is `/files/share?t=...`.
    link_prefix: str = "/files"
    signing_key: Secret | None = None
    # Cloud providers: the bucket (S3, GCS) or container (Azure) that holds the files.
    bucket: str | None = None
    # A folder inside the bucket that every file starts with, such as "vector". Empty: the bucket root.
    prefix: str = ""
    # The S3 or S3-compatible address (MinIO, R2), the Azure account address, or the
    # Google API address. Empty: the provider's own address. Plain http is for dev only.
    endpoint: str | None = None
    # The S3 region, such as "ap-south-1".
    region: str | None = None
    # S3 keys: give both or neither. Neither: the standard chain (environment, profile, IAM role).
    access_key: Secret | None = None
    secret_key: Secret | None = None
    # Azure: an account key or a SAS token. GCS: the text of a service account JSON key.
    # Neither: the platform's identity (IAM role, workload identity, managed identity).
    credential: Secret | None = None
    # The GCS project id.
    project: str | None = None

    def __post_init__(self) -> None:
        if self.provider not in PROVIDERS:
            raise ValueError(f"storage.provider must be one of {', '.join(PROVIDERS)}")
        if not isinstance(self.path, str) or not self.path or "\0" in self.path:
            raise ValueError("storage.path needs a folder name")
        folder = Path(self.path)
        if folder.is_absolute() or ".." in folder.parts or "\\" in self.path:
            raise ValueError("storage.path must be a folder inside the project, without .. or an absolute path")
        if not 1 <= self.max_size <= MAX_FILE_BYTES:
            raise ValueError(f"storage.max_size must be from 1 to {MAX_FILE_BYTES} bytes")
        if not 1 <= self.max_link_seconds <= MAX_LINK_SECONDS:
            raise ValueError(f"storage.max_link_seconds must be from 1 to {MAX_LINK_SECONDS}")
        prefix = self.link_prefix
        if not prefix.startswith("/") or prefix.endswith("/") or any(c in prefix for c in "?#\\") or any(c.isspace() for c in prefix):
            raise ValueError("storage.link_prefix must start with / and not end with /, and hold no spaces, ?, # or \\")
        if self.signing_key is not None and len(self.signing_key.reveal().encode()) < MIN_KEY_BYTES:
            raise ValueError(f"storage.signing_key needs at least {MIN_KEY_BYTES} bytes")
        self._check_cloud()

    def _check_cloud(self) -> None:
        allowed = CLOUD_FIELDS[self.provider]
        given = {
            "bucket": self.bucket, "prefix": self.prefix or None, "endpoint": self.endpoint,
            "region": self.region, "access_key": self.access_key, "secret_key": self.secret_key,
            "credential": self.credential, "project": self.project,
        }
        for name, value in given.items():
            if value is not None and name not in allowed:
                raise ValueError(f"storage.{name} does not apply to provider {self.provider!r}")
        if self.provider == "local":
            return
        if self.bucket is None or not BUCKET.fullmatch(self.bucket):
            raise ValueError(f"storage.bucket needs the bucket or container name for provider {self.provider!r}")
        if self.prefix and (not PREFIX.fullmatch(self.prefix) or ".." in self.prefix.split("/")):
            raise ValueError("storage.prefix must be folder names with / between them, without ..")
        if self.endpoint is not None and not self.endpoint.startswith(("https://", "http://")):
            raise ValueError("storage.endpoint must start with https:// (or http:// in dev)")
        if self.provider == "azure" and self.endpoint is None:
            raise ValueError("storage.endpoint needs the Azure account address, such as https://ACCOUNT.blob.core.windows.net")
        if (self.access_key is None) != (self.secret_key is None):
            raise ValueError("storage.access_key and storage.secret_key go together: give both or neither")
