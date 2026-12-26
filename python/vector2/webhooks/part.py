"""What the webhooks feature tells the core: how a `@webhook` method becomes a route."""

from typing import TYPE_CHECKING, Any

from vector2.core.parts import Part, register

if TYPE_CHECKING:
    from vector2.core.graph import Graph


class WebhookPart(Part):
    def route(self, mark: Any) -> Any:
        if mark.webhook is None:
            return None
        return _operation

    def open(self, graph: Graph, stack: Any) -> None:
        from vector2.webhooks.pruning import start_pruners

        start_pruners(graph, stack)


def _operation(graph: Graph, cls: type, name: str, mark: Any) -> Any:
    from vector2.core.plan import _join
    from vector2.core.unit import UNIT_PATH
    from vector2.webhooks.route import operation

    return operation(graph, cls, name, mark, _join(getattr(cls, UNIT_PATH), mark.path, f"{cls.__name__}.{name}"))


register(WebhookPart())
