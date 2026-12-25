"""Which parts of the framework an app uses, and what the core asks them.

A feature is a folder of its own. When its package loads, it registers one
`Part`. The core never imports a feature: it asks the registered parts what
they answer for their own types and marks. A part exists only when its feature
has loaded, so an app that uses no mail or cache never loads them.
"""

import sys
from collections.abc import Callable
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from vector2.core.graph import Graph, Node


class Part:
    """The questions the core asks a feature. Each default answers nothing, so a part
    overrides only what its feature needs."""

    # Lower is asked first. A part sets it only when it uses what another one declared.
    turn = 50

    def provide(self, wanted: type, graph: "Graph", need: str) -> "Node | None":
        """A provider for a type that nothing listed gives, such as `Db` or `Storage`. None: not this part's."""
        return None

    def exact(self, wanted: type) -> bool:
        """True: only a provider of exactly this type gives it, never a subclass. A repository is one."""
        return False

    def declare(self, graph: "Graph") -> None:
        """Before the order of the providers is worked out. May ask for providers, such as a database."""

    def start(self, graph: "Graph") -> None:
        """After the values exist. Binds what the units declare, such as jobs or cached methods."""

    def open(self, graph: "Graph", stack: Any) -> None:
        """While the app runs. Opens what the app keeps, such as the query cache. `stack` closes it."""

    def routes(self, graph: "Graph", cls: type) -> list[tuple[str, Callable, Any]]:
        """Routes that a unit gets without a marked method, such as pages: (name, make, mark)."""
        return []

    def route(self, mark: Any) -> Callable | None:
        """How to make the route of a marked method, when it is not an ordinary one, such as a webhook."""
        return None

    def row_param(self, param: Any, hint: Any, placeholders: list[str]) -> tuple[str, Any] | None:
        """A parameter whose type is a model, which loads its row from the path: (path name, shape)."""
        return None

    def body_check(self, param: Any, shape: Any, here: str) -> None:
        """Refuses a request body that a client must not send, such as a whole model."""

    def check_type(self, base: type) -> None:
        """Checks a class of an answer when the app starts, not at its first request."""


_registered: list[Part] = []


def register(part: Part) -> None:
    """Called once by a feature when it loads. A part of the same class is not added twice.

    An app starts in the same order, whatever it imports first."""
    if not any(type(known) is type(part) for known in _registered):
        _registered.append(part)
        _registered.sort(key=lambda each: (each.turn, type(each).__module__))


def parts() -> tuple[Part, ...]:
    """The parts of the features that have loaded, in their order."""
    return tuple(_registered)


def loaded(module: str) -> bool:
    """Whether the app has loaded this module of the framework, such as `data.model`."""
    return f"vector2.{module}" in sys.modules


def is_class(wanted: object, module: str, name: str) -> bool:
    """Whether `wanted` is that class. It reads names only, so it loads nothing."""
    return getattr(wanted, "__module__", None) == module and getattr(wanted, "__qualname__", None) == name
