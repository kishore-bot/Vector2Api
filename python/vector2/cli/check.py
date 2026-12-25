"""Reads the source of units and reports what cannot be seen at startup.

A unit has one instance for all requests. A handler that stores something on
`self` shares it with every other request, also with those of other tenants.
"""

import ast
import inspect
import textwrap
from collections.abc import Iterator
from dataclasses import dataclass

# Decorators whose functions share the unit across calls.
_HANDLERS = {"query", "command", "stream", "contract", "job", "listen", "rag", "cag"}


@dataclass(frozen=True, slots=True)
class Finding:
    file: str
    line: int
    message: str
    # A "warning" is shown, and the check still passes.
    level: str = "error"

    def __str__(self) -> str:
        note = "warning: " if self.level == "warning" else ""
        return f"{self.file}:{self.line}: {note}{self.message}" if self.file else f"{note}{self.message}"


def check_unit(unit: type) -> list[Finding]:
    """Problems in the source of one unit."""
    try:
        lines, first = inspect.getsourcelines(unit)
        file = inspect.getsourcefile(unit) or "?"
    except OSError, TypeError:
        return []  # made at run time, there is no source to read
    tree = ast.parse(textwrap.dedent("".join(lines)))
    body = tree.body[0]
    if not isinstance(body, ast.ClassDef):
        return []
    return [
        Finding(
            file,
            first + node.lineno - 1,
            f"{unit.__name__}.{method.name} stores request data in {_name(node)}. All requests "
            "share this object. Use a local variable, or a provider with the scope request",
        )
        for method in body.body
        if isinstance(method, ast.FunctionDef | ast.AsyncFunctionDef) and _is_handler(method)
        for node in _writes_to_self(method)
    ]


def _is_handler(method: ast.FunctionDef | ast.AsyncFunctionDef) -> bool:
    for decorator in method.decorator_list:
        target = decorator.func if isinstance(decorator, ast.Call) else decorator
        # `@query` and `@vector2.query`
        name = target.attr if isinstance(target, ast.Attribute) else getattr(target, "id", None)
        if name in _HANDLERS:
            return True
    return False


def _writes_to_self(method: ast.FunctionDef | ast.AsyncFunctionDef) -> Iterator[ast.Attribute]:
    """Every `self.x = ...`, also in tuples, loops, `with` and nested functions."""
    if not method.args.args:
        return
    own = method.args.args[0].arg
    for node in ast.walk(method):
        if (
            isinstance(node, ast.Attribute)
            and isinstance(node.ctx, ast.Store | ast.Del)
            and isinstance(node.value, ast.Name)
            and node.value.id == own
        ):
            yield node


def _name(node: ast.Attribute) -> str:
    return f"{node.value.id}.{node.attr}"  # type: ignore[attr-defined]
