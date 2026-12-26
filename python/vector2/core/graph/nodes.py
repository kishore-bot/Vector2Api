"""The providers and what they ask for: the nodes of the graph, and the order in
which they start."""

from collections.abc import Iterable
from dataclasses import dataclass, field
from typing import Any, Literal

from vector2.core.errors import StartupError
from vector2.core.unit import Caller


@dataclass(eq=False, slots=True)
class Node:
    """One thing that others can ask for by its type."""

    name: str
    kind: Literal["unit", "object", "class", "function", "caller", "settings"]
    provides: type
    scope: Literal["app", "request"]
    # The class, the function or the object itself.
    source: Any
    needs: dict[str, "Node"] = field(default_factory=dict)
    # Places that asked for it, such as `Orders.store`.
    used_by: list[str] = field(default_factory=list)
    # The @provider(name=...) text, or None for an unnamed provider.
    label: str | None = None
    # "listed" (App provide/replace), "automatic" (a @provider found in a module), "replaced"
    # (in a test), or "built": the framework opens it from vector.toml.
    found: str = "listed"
    # Where an automatic provider is: "module:line".
    origin: str | None = None
    # The constructor parameters of a provided class, which are passed when it is made.
    takes: tuple[str, ...] = ()
    # True for the node that gives every provider of a type, as a list.
    collects: bool = False
    # The flavors where it is used. None: every flavor.
    flavors: tuple[str, ...] | None = None


@dataclass(frozen=True, slots=True)
class Want:
    """One thing a unit, class or provider function asks for."""

    wanted: type
    label: str | None = None
    # `list[X]`: every provider of X, in order.
    many: bool = False
    # A parameter or field with a default: it may get nothing.
    optional: bool = False


CALLER = Node("Caller", "caller", Caller, "request", None)


def in_order(nodes: Iterable[Node]) -> list[Node]:
    """Everything the nodes need, then the nodes. Refuses circles."""
    order: dict[Node, None] = {}

    def visit(node: Node, path: list[Node]) -> None:
        if node in path:
            names = [n.name for n in [*path[path.index(node) :], node]]
            raise StartupError(
                f"these need each other in a circle: {' -> '.join(names)}. "
                "Move the shared part into a third one."
            )
        if node not in order:
            for needed in node.needs.values():
                visit(needed, [*path, node])
            order[node] = None

    for node in nodes:
        visit(node, [])
    return list(order)
