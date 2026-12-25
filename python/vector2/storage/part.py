"""What the storage feature tells the core: the `Storage` of `[storage]` in vector.toml."""

from typing import TYPE_CHECKING

from vector2.core.graph.nodes import Node
from vector2.core.parts import Part, is_class, register

if TYPE_CHECKING:
    from vector2.core.graph import Graph


class StoragePart(Part):
    def provide(self, wanted: type, graph: Graph, need: str) -> Node | None:
        if not is_class(wanted, "vector2.storage.api", "Storage"):
            return None
        from vector2.storage import StorageSettings, open_storage

        # The provider holds no open resources: it only checks the settings.
        settings = graph.read("storage", StorageSettings, need)
        return Node("Storage", "object", wanted, "app",
                    open_storage(settings, graph.config.folder, flavor=graph.config.flavor))


register(StoragePart())
