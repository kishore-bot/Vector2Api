"""Reads the providers and the type hints of a graph: what a provider is, what its
parameters ask for, and the names that error messages show. It wires nothing."""

import inspect
import sys
import types
import typing
from collections.abc import Callable, Iterator, AsyncIterator, Generator, AsyncGenerator
from dataclasses import MISSING
from typing import Annotated

from vector2.core.errors import StartupError
from vector2.core.graph.nodes import Node, Want
from vector2.core.types import hints, type_name
from vector2.core.unit import PROVIDER_FLAVORS, PROVIDER_GIVES, PROVIDER_NAME, PROVIDER_SCOPE, UNIT_PATH, Caller, Named


def _provider(source: object) -> Node:
    if isinstance(source, type):
        if UNIT_PATH in vars(source):
            raise StartupError(f"{source.__name__} is a unit. List it as App({source.__name__}, ...).")
        marks = vars(source)
        gives = marks.get(PROVIDER_GIVES)
        if gives is not None:
            _check_gives(source, gives)
        return Node(source.__name__, "class", source if gives is None else gives, marks.get(PROVIDER_SCOPE, "app"),
                    source, label=marks.get(PROVIDER_NAME), flavors=marks.get(PROVIDER_FLAVORS))
    if inspect.isfunction(source) or inspect.ismethod(source):
        scope = getattr(source, PROVIDER_SCOPE, "app")
        return Node(source.__name__, "function", _returned(source), scope, source,
                    label=getattr(source, PROVIDER_NAME, None), flavors=getattr(source, PROVIDER_FLAVORS, None))
    return Node(type(source).__name__, "object", type(source), "app", source)


def _check_gives(cls: type, gives: type) -> None:
    """A class that says it gives an interface must have its members. Nothing is guessed."""
    if _is_protocol(gives):
        missing = [name for name in typing.get_protocol_members(gives) if not _has_member(cls, name)]
        if missing:
            raise StartupError(f"{cls.__name__} says it gives {gives.__name__}, but has no "
                               f"{', '.join(missing)}. Add them, or fix gives=.")
    elif not issubclass(cls, gives):
        raise StartupError(f"{cls.__name__} says it gives {gives.__name__}, but does not extend it.")


def _has_member(cls: type, name: str) -> bool:
    return hasattr(cls, name) or name in inspect.get_annotations(cls)


def _is_protocol(hint: object) -> bool:
    return getattr(hint, "_is_protocol", False) is True


def _marked(name: str) -> list[object]:
    """The classes and functions marked with @provider that a module has, defined or imported.
    A module is read only if it is already imported: nothing is loaded by the framework."""
    module = sys.modules.get(name)
    if module is None:
        return []
    found: list[object] = []
    for value in list(vars(module).values()):
        if isinstance(value, type) and UNIT_PATH in vars(value):
            continue
        marked = (isinstance(value, type) or inspect.isfunction(value)) and PROVIDER_SCOPE in vars(value)
        if marked and not any(value is other for other in found):
            found.append(value)
    return found


def _unseen(wanted: type, need: str) -> str | None:
    """A marked provider of `wanted` in another loaded module. Only for the error message."""
    for name in list(sys.modules):
        for source in _marked(name):
            try:
                node = _provider(source)
                if _accepts(node, wanted, need):
                    return f"{node.name} at {_origin(source)}"
            except StartupError:
                continue  # a broken provider of another module is not this error
    return None


def _origin(source: object) -> str:
    line = getattr(getattr(source, "__code__", None), "co_firstlineno", None)
    if line is None:
        try:
            line = inspect.getsourcelines(source)[1]
        except (OSError, TypeError):
            line = "?"
    return f"{getattr(source, '__module__', '?')}:{line}"


def _title(node: Node) -> str:
    text = node.name if node.label is None else f"{node.name} named {node.label!r}"
    return f"{text} at {node.origin}" if node.origin else text


def _named(wanted: type, label: str | None) -> str:
    return type_name(wanted) if label is None else f"{type_name(wanted)} named {label!r}"


def _accepts(node: Node, wanted: type, need: str) -> bool:
    """The provider's type is `wanted`, or a subclass of it. A protocol takes only its exact type."""
    if node.provides is wanted:
        return True
    if _is_protocol(wanted):
        return False
    return _is_a(node.provides, wanted, need)


def _collector(keys: list[str]) -> Callable[..., list]:
    def collect(**items: object) -> list:
        return [items[key] for key in keys]

    return collect


def _returned(function: Callable) -> type:
    """What a provider function returns, or yields."""
    name = function.__name__
    if inspect.isgeneratorfunction(function):
        wrappers, example = (Iterator, Generator), "Iterator[Db]"
    elif inspect.isasyncgenfunction(function):
        wrappers, example = (AsyncIterator, AsyncGenerator), "AsyncIterator[Db]"
    else:
        wrappers, example = None, "Db"
    hint = hints(function, name).get("return")
    if wrappers is not None:
        hint = typing.get_args(hint)[0] if typing.get_origin(hint) in wrappers else None
    if not isinstance(hint, type) or hint is type(None):
        raise StartupError(f"{name} must say what it provides, such as `-> {example}`")
    if hint is Caller:
        raise StartupError(f"{name} cannot provide a Caller. It comes from the login.")
    return hint


def _needs_of(node: Node) -> tuple[dict[str, Want], tuple[str, ...]]:
    """What a node asks for, and the constructor parameters that are passed when it is made."""
    if node.kind == "object":
        return {}, ()
    if node.kind == "function":
        return _function_wants(node), ()
    wants = {}
    for name, hint in hints(node.source, node.name).items():
        if typing.get_origin(hint) is typing.ClassVar:
            continue
        optional = _has_default(node.source, name)
        if optional and not _is_list(hint):
            continue
        wants[name] = _want(hint, f"{node.name}.{name}", optional)
    if node.kind != "class":
        return wants, ()
    init = _init_wants(node)
    wants.update(init)
    return wants, tuple(init)


def _function_wants(node: Node) -> dict[str, Want]:
    found = hints(node.source, node.name)
    wants = {}
    for param in inspect.signature(node.source).parameters.values():
        place = f"{node.name}.{param.name}"
        optional = param.default is not param.empty
        if optional and not _is_list(found.get(param.name)):
            continue
        if param.kind in (param.POSITIONAL_ONLY, param.VAR_POSITIONAL, param.VAR_KEYWORD):
            raise StartupError(f"{place}: use plain parameters, without *, ** or /")
        if param.name not in found:
            raise StartupError(f"{place} needs a type, such as {param.name}: Settings")
        wants[param.name] = _want(found[param.name], place, optional)
    return wants


def _init_wants(node: Node) -> dict[str, Want]:
    """The required parameters of a provided class's constructor, which need a type."""
    cls = node.source
    if cls.__init__ is object.__init__:
        return {}
    try:
        params = inspect.signature(cls).parameters.values()
    except (TypeError, ValueError):
        return {}
    found = hints(cls.__init__, f"{node.name}.__init__")
    wants = {}
    for param in params:
        if param.kind in (param.VAR_POSITIONAL, param.VAR_KEYWORD) or param.default is not param.empty:
            continue
        place = f"{node.name}.{param.name}"
        if param.kind is param.POSITIONAL_ONLY:
            raise StartupError(f"{place}: use plain parameters, without /")
        if param.name not in found:
            raise StartupError(f"cannot create {node.name}: provided classes take no arguments unless each "
                               f"has a type, such as {param.name}: Settings. {place} needs one.")
        wants[param.name] = _want(found[param.name], place)
    return wants


def _strip(hint: object) -> object:
    return typing.get_args(hint)[0] if typing.get_origin(hint) is Annotated else hint


def _is_list(hint: object) -> bool:
    return typing.get_origin(_strip(hint)) is list


def _want(hint: object, where: str, optional: bool = False) -> Want:
    """Reads a type hint: `Pool`, `Annotated[Pool, Named("reports")]` or `list[HealthCheck]`."""
    label = None
    if typing.get_origin(hint) is Annotated:
        base, *extra = typing.get_args(hint)
        names = [item for item in extra if isinstance(item, Named)]
        if len(names) > 1:
            raise StartupError(f"{where}: use one Named, not {len(names)}")
        label = names[0].name if names else None
        hint = base
    if typing.get_origin(hint) is list:
        (item,) = typing.get_args(hint)
        if not isinstance(item, type):
            raise StartupError(f"{where} must be list[SomeClass], not list[{type_name(item)}]")
        return Want(item, None, True, optional)
    if not isinstance(hint, type):
        raise StartupError(f"{where} must name a class, not {type_name(hint)}")
    return Want(hint, label)


def _has_default(cls: type, name: str) -> bool:
    if (entry := getattr(cls, "__dataclass_fields__", {}).get(name)) is not None:
        return entry.default is not MISSING or entry.default_factory is not MISSING
    return not isinstance(getattr(cls, name, MISSING), types.MemberDescriptorType | type(MISSING))


def _is_a(provided: type, wanted: type, need: str) -> bool:
    try:
        return issubclass(provided, wanted)
    except TypeError as e:
        raise StartupError(
            f"{need}, but it cannot be compared with the providers ({e}). Use a normal base class."
        ) from e
