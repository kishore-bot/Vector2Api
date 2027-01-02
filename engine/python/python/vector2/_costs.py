"""For `vector2 check`: a route that is open to everybody, sends mail or asks AI,
and has no `rate=`: anybody can run up the bill. Only the plain form is told: a
call on an annotated attribute or parameter, followed into the methods of the
app's own classes. Read from the source, never run."""

import ast
import inspect
import sys
import textwrap
from typing import Annotated, get_args, get_origin

from vector2.declare import Inject

# The class of a module, what it costs, and the methods that cost it.
_COSTS = (("vector2.mail", "Mailer", "sends mail", ("send",)),
          ("vector2.ai", "AI", "asks AI", ("ask", "stream", "embed")))


# A module adds itself when it is imported. Each `hook(units, names of the routes)` runs in
# `vector2 check`, where no module is open, and gives texts: what the start would refuse.
on_check = []


def of_modules(app):
    """What the modules in use find wrong."""
    names = {handler for _, _, handler in app.routes()}
    return [text for hook in on_check for text in hook(app._units(), names)]


def check(units, routes):
    """`(file, line, text)`. `routes`: `(number of the unit, method name, name)`
    of each route with `public=True` and no `rate=`."""
    costs = {getattr(sys.modules[module], name): (what, methods)
             for module, name, what, methods in _COSTS if module in sys.modules}
    if not costs:
        return []
    found = []
    for unit, function, name in routes:
        if (hit := _first(units[unit], function, costs, set())) is not None:
            file, line, what = hit
            found.append((file, line, f"{name} is public, has no rate= and {what}: anybody can call it as often "
                                      "as they like. Add rate=, or ask for a caller."))
    return found


def _annotations(of):
    try:
        return inspect.get_annotations(of, eval_str=True)
    except Exception:
        return {}


def _plain(hint):
    """The class of `Inject[T]` and of `Annotated[T, ...]`."""
    if get_origin(hint) is Inject:
        hint = get_args(hint)[0]
    return hint.__origin__ if get_origin(hint) is Annotated else hint


def _first(cls, method, costs, seen):
    """`(file, line, what)` of the first call that costs, or None."""
    function = inspect.unwrap(getattr(cls, method, None))
    if not inspect.isfunction(function) or function in seen:
        return None
    seen.add(function)
    try:
        lines, start = inspect.getsourcelines(function)
        body = ast.parse(textwrap.dedent("".join(lines))).body[0]
    except (OSError, TypeError, SyntaxError, IndexError):
        return None
    members = {}
    for one in reversed(cls.__mro__):
        members |= _annotations(one)
    params = _annotations(function)
    for node in ast.walk(body):
        if not isinstance(node, ast.Call) or not isinstance(node.func, ast.Attribute):
            continue
        match node.func.value:
            case ast.Name(id="self"):
                owner = cls
            case ast.Name(id=name):
                owner = params.get(name)
            case ast.Attribute(value=ast.Name(id="self"), attr=name):
                owner = members.get(name)
            case _:
                continue
        owner = _plain(owner)
        if not isinstance(owner, type):
            continue
        for costly, (what, methods) in costs.items():
            if issubclass(owner, costly) and node.func.attr in methods:
                return function.__code__.co_filename, start + node.lineno - 1, what
        if (hit := _first(owner, node.func.attr, costs, seen)) is not None:
            return hit
    return None
