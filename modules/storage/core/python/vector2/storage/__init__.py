"""Files of the tenant: `Storage` for every provider. Declarations only: the work is
done in Rust, by the storage module (`local`, `s3`, `gcs`, `azure`) chosen by the
`kind` of each `[storage]` entry."""

from vector2.errors import TooLarge
from vector2.storage.api import Storage
from vector2.storage.files import FileInfo, FileRef

__all__ = ["FileInfo", "FileRef", "Storage", "TooLarge"]
