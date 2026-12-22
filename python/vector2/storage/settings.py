"""`[storage]` in vector.toml: where files are kept, and how big and how long."""

import dataclasses
from pathlib import Path

from vector2.config.secret import Secret

# A signing key shorter than this is easy to guess.
MIN_KEY_BYTES = 32
MAX_FILE_BYTES = 10 * 1024**3
MAX_LINK_SECONDS = 7 * 24 * 3600


@dataclasses.dataclass(frozen=True)
class StorageSettings:
    """`[storage]`. Sizes are in bytes, times in seconds. Only `provider = "local"`
    exists now. The signing key comes from the vault: `vector secrets set storage.signing_key`."""

    provider: str = "local"
    # Folder for local files, relative to the project folder.
    path: str = ".vector/files"
    max_size: int = 50 * 1024 * 1024
    max_link_seconds: int = 3600
    # The address that signed links start with. No route serves it yet.
    link_prefix: str = "/files/"
    signing_key: Secret | None = None

    def __post_init__(self) -> None:
        if self.provider != "local":
            raise ValueError(f"storage provider {self.provider!r} is not available yet. Use 'local'")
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
        if not prefix.startswith("/") or any(c in prefix for c in "?#\\") or any(c.isspace() for c in prefix):
            raise ValueError("storage.link_prefix must start with / and hold no spaces, ?, # or \\")
        if self.signing_key is not None and len(self.signing_key.reveal().encode()) < MIN_KEY_BYTES:
            raise ValueError(f"storage.signing_key needs at least {MIN_KEY_BYTES} bytes")
