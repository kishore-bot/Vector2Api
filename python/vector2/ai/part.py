"""What the AI feature tells the core: the `Connections` of `[connect]`, and the
gateway and memory of `[ai]`. They are read and checked when a unit first asks."""

from typing import TYPE_CHECKING

from vector2.core.graph.nodes import Node
from vector2.core.parts import Part, is_class, register

if TYPE_CHECKING:
    from vector2.core.graph import Graph

# Checked by name, so an app without AI never imports these modules. Rag is in vector2/rag.py.
_AI_CLASSES = (("vector2.ai.gateway", "AI"), ("vector2.ai.memory", "Memory"))


class AiPart(Part):
    def provide(self, wanted: type, graph: Graph, need: str) -> Node | None:
        if is_class(wanted, "vector2.ai.connect", "Connections"):
            return _connections(wanted, graph)
        if any(is_class(wanted, module, name) for module, name in _AI_CLASSES):
            return _ai(wanted, graph, need)
        return None


def _connections(wanted: type, graph: Graph) -> Node:
    """The `[connect]` remote services. Checked here, at startup; nothing is sent until a call."""
    from vector2.ai.connect import read_connections

    specs = read_connections(graph.config.raw("connect"))
    tokens = {}
    for spec in specs:
        if spec.token_name is not None and spec.token_name not in tokens:
            found = graph.config.secret(spec.token_name)
            if found is not None:
                tokens[spec.token_name] = found
    return Node("Connections", "object", wanted, "app", wanted(specs, tokens=tokens))


def _ai(wanted: type, graph: Graph, need: str) -> Node:
    """The gateway or memory of `[ai]`."""
    from vector2.ai import settings as ai_settings
    from vector2.ai.gateway import AI
    from vector2.data.db import Db

    found = graph.read("ai", ai_settings.AiSettings, need)
    db = graph.find(Db, need, "app")
    if wanted is AI:
        # Settings are checked now, so a wrong value stops the app before it serves.
        models = ai_settings.models(found, graph.config.flavor)
        node = Node("AI", "function", AI, "app", lambda db: ai_settings.gateway(found, db, models))
        node.needs["db"] = db
        return node
    gateway = graph.find(AI, need, "app")
    make = ai_settings.memory
    node = Node(wanted.__name__, "function", wanted, "app", lambda db, ai: make(found, db, ai))
    node.needs.update(db=db, ai=gateway)
    return node


register(AiPart())
