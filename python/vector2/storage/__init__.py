"""Files: one `Storage` type for every provider. Internal: the public API is `vector2`."""

from vector2.storage.api import Storage, open_storage
from vector2.storage.port import FileRef, TooLarge
from vector2.storage.settings import StorageSettings

__all__ = ["FileRef", "Storage", "StorageSettings", "TooLarge", "open_storage"]
