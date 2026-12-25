"""Creates the values of the graph: the providers that need no waiting, and the
ones that open and close with the app."""

import contextlib
import dataclasses
import inspect
import typing
from collections.abc import Callable

from vector2.core.errors import StartupError
from vector2.core.graph.nodes import Node
from vector2.core.graph.read import _is_protocol


def _refuse_arguments(node: Node) -> None:
    try:
        inspect.signature(node.source).bind()
    except TypeError as e:
        raise StartupError(f"cannot create {node.name}: units take no arguments ({e})") from e


def _is_plain(function: Callable) -> bool:
    return not (
        inspect.iscoroutinefunction(function)
        or inspect.isgeneratorfunction(function)
        or inspect.isasyncgenfunction(function)
    )


def _make(node: Node, arguments: dict[str, object]) -> object:
    """Creates a value that needs no waiting and no closing. A class gets its constructor
    parameters in the constructor, and its other needs as attributes. A dataclass gets all in
    its constructor."""
    if node.kind == "class":
        made = node.source(**{name: arguments[name] for name in node.takes})
        for name, value in arguments.items():
            if not (name in node.takes and dataclasses.is_dataclass(node.source)):
                setattr(made, name, value)
        return made
    return _checked(node, node.source(**arguments))


async def _open(
    stack: contextlib.AsyncExitStack, node: Node, arguments: dict[str, object]
) -> object:
    if node.kind == "class" or _is_plain(node.source):
        return _make(node, arguments)
    if inspect.iscoroutinefunction(node.source):
        made = await node.source(**arguments)
    elif inspect.isasyncgenfunction(node.source):
        opened = contextlib.asynccontextmanager(node.source)(**arguments)
        made = await stack.enter_async_context(opened)
    else:
        made = stack.enter_context(contextlib.contextmanager(node.source)(**arguments))
    return _checked(node, made)


def _checked(node: Node, made: object) -> object:
    if _is_protocol(node.provides):
        missing = [name for name in typing.get_protocol_members(node.provides) if not hasattr(made, name)]
        if missing:
            raise TypeError(f"{node.name} gave {type(made).__name__}, which has no {', '.join(missing)} "
                            f"of {node.provides.__name__}")
    elif not isinstance(made, node.provides):
        raise TypeError(f"{node.name} gave {type(made).__name__}, not {node.provides.__name__}")
    return made


def _list(places: list[str]) -> str:
    return ", ".join(places) or "nothing"
