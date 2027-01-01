"""For `vector2 check`: a `@query` that calls a `@db` function that writes. A query
only reads, so such a call always ends in 500.

Only what surely happens is told. In the query itself every call counts, also one
under an `if`: a query may never write. In a method of yours that it calls, only a
call that no `if`, loop or `return` stands before: that method may serve a
command too. Calls are seen on `self`, on an annotated attribute and on an
annotated parameter. Read from the source, never run."""

import ast
import inspect
import textwrap

from vector2._costs import _annotations, _plain
from vector2.db import trace
from vector2.db.decorator import DECLARED_ATTR

# What may not run what stands in it.
_MAYBE = (ast.If, ast.For, ast.AsyncFor, ast.While, ast.Try, ast.TryStar, ast.Match, ast.IfExp, ast.BoolOp,
          ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp)
# Runs later, if at all.
_LATER = (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda, ast.ClassDef)


def check(units):
    """`(file, line, text)` of each such `@query` of the classes."""
    found = []
    for unit in units:
        for name, member in inspect.getmembers(unit, inspect.isfunction):
            mark = getattr(member, "__vector_operation__", None)
            if mark is None or mark.method != "GET" or mark.streams or mark.session or mark.raw:
                continue
            if (hit := _first(unit, name, set(), query=True)) is not None:
                file, line, writer = hit
                found.append((file, line, f"{unit.__qualname__}.{name} is a @query and calls {writer}, which "
                                          "writes: a query only reads, so the request gets 500. Use @command."))
    return sorted(set(found))


def _writes(cls, declared):
    """Whether the plan of the `@db` function writes, as the start decides it."""
    methods = {}
    for one in cls.__mro__:
        for member in vars(one).values():
            other = getattr(member, DECLARED_ATTR, None)
            if other is not None and other.owner == declared.owner and other.database == declared.database:
                methods.setdefault(other.name, other.function)
    try:
        return (declared.plan or trace.trace(declared.function, methods)).writes
    except Exception:
        # The start says what is wrong with it.
        return False


def _calls(body, query):
    """The calls that count: of a query all of them, of another method those that
    surely run."""
    waiting = list(body)
    while waiting:
        node = waiting.pop(0)
        if isinstance(node, _LATER):
            continue
        if not query:
            if isinstance(node, _MAYBE):
                # Nothing after it is sure: it may have left the method.
                if any(isinstance(part, ast.Return | ast.Raise) for part in ast.walk(node)):
                    return
                continue
            if isinstance(node, ast.Raise):
                return
        if isinstance(node, ast.Call):
            yield node
        waiting[:0] = ast.iter_child_nodes(node)


def _first(cls, method, seen, query=False):
    """`(file, line, writer)` of the first write that the method comes to, or None."""
    function = inspect.unwrap(getattr(cls, method, None))
    if not inspect.isfunction(function) or (cls, function) in seen:
        return None
    seen.add((cls, function))
    try:
        lines, start = inspect.getsourcelines(function)
        body = ast.parse(textwrap.dedent("".join(lines))).body[0].body
    except (OSError, TypeError, SyntaxError, IndexError, AttributeError):
        return None
    members = {}
    for one in reversed(cls.__mro__):
        members |= _annotations(one)
    params = _annotations(function)
    for node in _calls(body, query):
        match node.func:
            case ast.Attribute(value=ast.Name(id="self"), attr=name):
                owner = cls
            case ast.Attribute(value=ast.Name(id=holder), attr=name):
                owner = params.get(holder)
            case ast.Attribute(value=ast.Attribute(value=ast.Name(id="self"), attr=holder), attr=name):
                owner = members.get(holder)
            case _:
                continue
        owner = _plain(owner)
        if not isinstance(owner, type):
            continue
        called = inspect.getattr_static(owner, name, None)
        declared = getattr(called, DECLARED_ATTR, None)
        where = function.__code__.co_filename, start + node.lineno - 1
        if declared is not None:
            if _writes(owner, declared):
                return *where, f"{owner.__qualname__}.{name}"
        elif (hit := _first(owner, name, seen)) is not None:
            # Said where the query calls, when the write is further down.
            return (*where, hit[2]) if query else hit
    return None
