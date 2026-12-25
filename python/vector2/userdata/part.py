"""What the userdata feature tells the core: `UserData`, with the personal tables
of all the models that the app imports."""

import importlib
from typing import TYPE_CHECKING

from vector2.core.graph.nodes import Node
from vector2.core.parts import Part, is_class, register

if TYPE_CHECKING:
    from vector2.core.graph import Graph


class UserDataPart(Part):
    def provide(self, wanted: type, graph: Graph, need: str) -> Node | None:
        if not is_class(wanted, "vector2.userdata.service", "UserData"):
            return None
        from vector2.data.db import Db
        from vector2.data.model import Model
        from vector2.userdata.plan import plan_of

        for file in sorted(graph.config.folder.glob("features/*/models.py")):
            if file.parent.name.isidentifier():
                importlib.import_module(f"features.{file.parent.name}.models")
        tables = plan_of(Model.__subclasses__())
        db = graph.find(Db, need, "app")
        data = wanted(lambda: graph.values[db], tables, lambda: graph.policy and graph.policy.access)
        return Node("UserData", "object", wanted, "app", data, {"db": db})


register(UserDataPart())
