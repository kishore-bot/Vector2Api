"""The source check of an `@db` function, over `ast`. It runs once at startup,
before the trace. It is an allow-list: a node that is not listed is refused, with
its place, the reason and what to write instead. Traps: traps.md."""

import ast
import builtins
import dataclasses
import datetime
import decimal
import enum
import inspect
import textwrap
import types
import uuid
from collections.abc import Callable
from typing import Any

from vector2.db import messages
from vector2.db.decorator import DECLARED_ATTR
from vector2.db.model import Model
from vector2.db.source_rules import (
    ALLOWED_BINOP, ALLOWED_COMPARE, ALLOWED_UNARY, FORBIDDEN, FORBIDDEN_OPS, METHODS, PURE_BUILTINS,
    clock_or_random,
)
from vector2.errors import StartupError, VectorError

# Node types that a plan body may contain (operators and contexts are nodes too).
_ALLOWED = {
    ast.Return, ast.Assign, ast.Expr, ast.Pass, ast.Name, ast.Constant, ast.Attribute, ast.Call, ast.keyword,
    ast.Compare, ast.BinOp, ast.UnaryOp, ast.List, ast.Tuple, ast.ListComp, ast.comprehension, ast.JoinedStr,
    ast.Load, ast.Store, *ALLOWED_BINOP, *ALLOWED_COMPARE, *ALLOWED_UNARY,
}


def check(function: Callable[..., Any], methods: frozenset[str]) -> None:
    """Refuses the first construct of `function` that a plan may not have. `methods` are the
    `@db` methods of the same class, which the function may call as `self.name(...)`."""
    try:
        text = textwrap.dedent(inspect.getsource(function))
    except (OSError, TypeError) as error:
        raise StartupError(f"vector2: {function.__qualname__}: the source cannot be read ({error})") from None
    definition = ast.parse(text).body[0]
    if not isinstance(definition, ast.FunctionDef):
        raise StartupError(f"vector2: {function.__qualname__}: an @db function must be a normal def")
    scope = _Scope(function, methods, definition)
    allowed = _allowed_comprehensions(definition, scope)
    for statement in definition.body:
        _walk(statement, scope, allowed)


@dataclasses.dataclass(slots=True)
class _Scope:
    function: Callable[..., Any]
    methods: frozenset[str]
    definition: ast.FunctionDef
    self_name: str = ""
    locals: set[str] = dataclasses.field(default_factory=set)
    arguments: set[str] = dataclasses.field(default_factory=set)

    def __post_init__(self) -> None:
        args = self.definition.args.args
        self.self_name = args[0].arg if args else "self"
        self.arguments = {arg.arg for arg in args[1:]}
        for node in ast.walk(self.definition):
            if isinstance(node, ast.Assign):
                self.locals.update(target.id for target in node.targets if isinstance(target, ast.Name))
            if isinstance(node, ast.comprehension) and isinstance(node.target, ast.Name):
                self.locals.add(node.target.id)

    def where(self, node: ast.AST) -> str:
        path = inspect.getsourcefile(self.function) or "?"
        line = self.function.__code__.co_firstlineno + getattr(node, "lineno", 1) - 1
        return f"{path}:{line} in {self.function.__qualname__}"

    def resolve(self, name: str) -> tuple[bool, Any]:
        """A name of the module, the closure or the builtins. Plan locals are not resolved."""
        closure = dict(zip(self.function.__code__.co_freevars, self._cells()))
        if name in closure:
            return True, closure[name]
        namespace = self.function.__globals__
        if name in namespace:
            return True, namespace[name]
        if hasattr(builtins, name):
            return True, getattr(builtins, name)
        return False, None

    def _cells(self) -> list[Any]:
        cells = self.function.__closure__ or ()
        return [cell.cell_contents for cell in cells]

    def fail(self, node: ast.AST, construct: str, reason: str, instead: str, rule: str) -> None:
        raise StartupError(messages.rejected(self.where(node), construct, reason, instead, rule))


def _allowed_comprehensions(definition: ast.FunctionDef, scope: _Scope) -> set[int]:
    """A comprehension is allowed as the one argument of `add(...)`, and where it makes
    result objects over constants, which Python writes out during the trace."""
    allowed = set()
    for node in ast.walk(definition):
        values = [node.value] if isinstance(node, ast.Return) else []
        if isinstance(node, ast.Call):
            values = [*node.args, *(keyword.value for keyword in node.keywords)]
        allowed.update(id(value) for value in values if _over_constants(value, scope))
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "add":
            if len(node.args) == 1 and isinstance(node.args[0], ast.ListComp):
                allowed.add(id(node.args[0]))
    return allowed


def _over_constants(node: ast.expr, scope: _Scope) -> bool:
    """`[X(...) for p in (1, 2, 3)]`: one name, constants written out, a result class."""
    if not isinstance(node, ast.ListComp) or len(node.generators) != 1:
        return False
    loop, made = node.generators[0], node.elt
    if loop.ifs or loop.is_async or not isinstance(loop.target, ast.Name):
        return False
    if not isinstance(loop.iter, ast.Tuple | ast.List):
        return False
    if not all(isinstance(item, ast.Constant) for item in loop.iter.elts):
        return False
    if not isinstance(made, ast.Call) or not isinstance(made.func, ast.Name):
        return False
    found, cls = scope.resolve(made.func.id)
    return found and dataclasses.is_dataclass(cls) and not issubclass(cls, Model)


def _walk(node: ast.AST, scope: _Scope, allowed: set[int]) -> None:
    kind = type(node)
    if kind in FORBIDDEN:
        construct, rule, instead = FORBIDDEN[kind]
        reason = messages.BRANCH_HINT if rule in _BRANCH_RULES else f"{construct} is not allowed in a plan."
        scope.fail(node, construct, reason, instead, rule)
    if kind not in _ALLOWED and kind is not ast.ListComp and kind is not ast.FormattedValue:
        scope.fail(node, kind.__name__, "this construct is not allowed in a plan.",
                   "use a word, a column or a constant", "plan-call")
    if kind is ast.FormattedValue:
        scope.fail(node, "f-string", "a value of the request in text is read once at startup.",
                   "keep the text constant, and put values in fields", "plan-format")
    if kind is ast.Expr and not isinstance(node.value, ast.Call | ast.Constant):
        scope.fail(node, "expression", "a line of a plan is a word or a call.", "call a word", "plan-call")
    if kind is ast.Assign:
        if len(node.targets) != 1 or not isinstance(node.targets[0], ast.Name):
            scope.fail(node, "=", "one name per line: x = ...", "x = ... with one name on the left", "plan-assign")
    if kind is ast.Compare:
        _compare(node, scope)
    if kind is ast.BinOp:
        _operator(node.op, node, scope)
    if kind is ast.UnaryOp:
        _operator(node.op, node, scope)
    if kind is ast.Name:
        _name(node, scope)
    if kind is ast.Attribute:
        _attribute(node, scope)
    if kind is ast.Call:
        _call(node, scope)
        # The callee was checked by _call; a self.method(...) callee is not an attribute read.
        callee = node.func
        if isinstance(callee, ast.Attribute) and isinstance(callee.value, ast.Name) and callee.value.id == scope.self_name:
            for child in (*node.args, *node.keywords):
                _walk(child, scope, allowed)
            return
    if kind is ast.ListComp:
        _comprehension(node, scope, allowed)
        return
    for child in ast.iter_child_nodes(node):
        _walk(child, scope, allowed)


def _operator(op: ast.AST, node: ast.AST, scope: _Scope) -> None:
    if type(op) in FORBIDDEN_OPS:
        construct, rule, instead = FORBIDDEN_OPS[type(op)]
        scope.fail(node, construct, "this operator is not allowed in a plan.", instead, rule)


def _compare(node: ast.Compare, scope: _Scope) -> None:
    for op in node.ops:
        _operator(op, node, scope)
        if type(op) not in ALLOWED_COMPARE and type(op) not in FORBIDDEN_OPS:
            scope.fail(node, "comparison", "this comparison is not allowed in a plan.", "use ==, !=, <, <=, > or >=",
                       "plan-bool")


# The rules of a branch: a plan has no branch, so each one gets the same hint.
_BRANCH_RULES = {"plan-if", "plan-loop", "plan-try"}
_SCALARS = (type(None), bool, int, float, str, bytes, decimal.Decimal, uuid.UUID, datetime.date, datetime.datetime, datetime.time, datetime.timedelta, enum.Enum)


def _allowed_value(value: object) -> bool:
    """The allow-list of a module value a plan may read: constants, tuples and frozensets of them,
    models, dataclasses, enums, vector2 errors, and words or @db functions. Everything else is refused."""
    if isinstance(value, _SCALARS):
        return True
    if isinstance(value, tuple | frozenset):
        return all(_allowed_value(item) for item in value)
    if isinstance(value, type):
        if value in (tuple, frozenset, str, int, float, bool):
            return True  # Only called with constants, see _named_call.
        return issubclass(value, Model | VectorError | enum.Enum) or dataclasses.is_dataclass(value)
    if isinstance(value, types.FunctionType):
        return hasattr(value, DECLARED_ATTR) or value.__module__.startswith("vector2.db.")
    return False


def _name(node: ast.Name, scope: _Scope) -> None:
    if not isinstance(node.ctx, ast.Load) or node.id in scope.locals or node.id in scope.arguments:
        return
    if node.id == scope.self_name:
        return
    found, value = scope.resolve(node.id)
    if not found:
        scope.fail(node, node.id, f"the name {node.id} is not defined at the place of the plan.",
                   "a name that exists when the module is loaded, or an argument", "plan-name")
    if not _allowed_value(value):
        scope.fail(node, node.id, f"{node.id} is a {type(value).__name__} of the module. A plan reads constants, "
                   "tuples, models, enums and @db functions only: other values can change after startup.",
                   "a constant, a tuple, a model, an enum, or a @db function", "plan-global")


def _attribute(node: ast.Attribute, scope: _Scope) -> None:
    if isinstance(node.value, ast.Name) and node.value.id == scope.self_name:
        scope.fail(node, f"self.{node.attr}", f"self.{node.attr} is read once at startup.",
                   "pass the value as an argument, or use a module constant", "plan-self")
    if _root_is_module(node, scope):
        scope.fail(node, f".{node.attr}", "a module value is read once at startup.",
                   "a constant of the module, or a word", "plan-call")


def _root_is_module(node: ast.AST, scope: _Scope) -> bool:
    while isinstance(node, ast.Attribute):
        node = node.value
    if not isinstance(node, ast.Name) or node.id in scope.locals or node.id in scope.arguments:
        return False
    found, value = scope.resolve(node.id)
    return found and isinstance(value, types.ModuleType)


def _call(node: ast.Call, scope: _Scope) -> None:
    func = node.func
    if isinstance(func, ast.Name):
        _named_call(node, func, scope)
    elif isinstance(func, ast.Attribute):
        _method_call(node, func, scope)
    else:
        scope.fail(node, "call", "this kind of call is not allowed in a plan.", "call a word or a model class", "plan-call")


def _named_call(node: ast.Call, func: ast.Name, scope: _Scope) -> None:
    if func.id in scope.locals or func.id in scope.arguments:
        scope.fail(node, f"{func.id}()", "a value of the plan is not a function.", "call a word", "plan-call")
    found, value = scope.resolve(func.id)
    if found and _allowed_callable(value):
        return
    if found and value in (tuple, frozenset, str, int, float, bool) and _constants_only(node):
        return
    refusal = clock_or_random(func.id)
    if refusal is not None:
        scope.fail(node, *refusal[:1], f"{func.id} reads the world once at startup, so every request would get the same value.",
                   refusal[2], refusal[1])
    scope.fail(node, f"{func.id}()", f"{func.id} is a plain function. It would run once at startup, not for each request.",
               "make it an @db function, or use a word (find, get, count, add, change, set_many, remove, save, check, group, page, "
               "optional, now, load)", "plan-call")


def _allowed_callable(value: Any) -> bool:
    from vector2.db import view, words_read, words_write, markers

    words = {words_read.find, words_read.get, words_read.count, words_read.group, words_read.page,
             words_read.desc, words_read.asc, words_write.add, words_write.change, words_write.remove,
             words_write.save, words_write.set_many, words_write.put_new, words_write.check, words_write.optional, markers.now,
             view.load}
    if any(value is word for word in words):
        return True
    if isinstance(value, type):
        return issubclass(value, Model | VectorError) or dataclasses.is_dataclass(value)
    return False


def _constants_only(node: ast.Call) -> bool:
    return all(isinstance(arg, ast.Constant | ast.Tuple | ast.List) for arg in node.args) and not node.keywords


def _method_call(node: ast.Call, func: ast.Attribute, scope: _Scope) -> None:
    base = func.value
    if isinstance(base, ast.Name) and base.id == scope.self_name:
        if func.attr in scope.methods:
            return
        scope.fail(node, f"self.{func.attr}()", "only the @db methods of the same class can be called in a plan.",
                   "make it an @db method, or pass the value as an argument", "plan-self")
    refusal = clock_or_random(func.attr)
    if refusal is not None:
        scope.fail(node, refusal[0], f"{func.attr} reads the world once at startup.", refusal[2], refusal[1])
    if func.attr not in METHODS:
        scope.fail(node, f".{func.attr}()", "this method is not allowed in a plan.",
                   "Column.desc(), Column.asc(), Column.in_(...), Column.contains(...), or a word", "plan-call")
    if _root_is_module(base, scope):
        scope.fail(node, f".{func.attr}()", "a method of a module is read once at startup.",
                   "a word or a column method", "plan-call")


def _comprehension(node: ast.ListComp, scope: _Scope, allowed: set[int]) -> None:
    if id(node) not in allowed:
        scope.fail(node, "[... for ...]", "a comprehension is allowed as the one argument of add(...), or to make result objects over constants.",
                   "add([X(...) for n in new.ids]) over a list argument, or [X(...) for p in (1, 2, 3)]", "plan-loop")
    if _over_constants(node, scope) and id(node) in allowed:
        _walk(node.elt, scope, allowed)
        return
    if len(node.generators) != 1 or node.generators[0].ifs or node.generators[0].is_async:
        scope.fail(node, "[... for ... if ...]", "one loop, without a condition, over a list argument.",
                   "add([X(...) for n in new.ids])", "plan-loop")
    source = node.generators[0].iter
    if not _is_attribute_of_arg(source, scope):
        scope.fail(node, "for ... in", "a comprehension loops only over a list argument.",
                   "a list argument of the function, such as new.ids", "plan-loop")
    _walk(node.elt, scope, allowed)


def _is_attribute_of_arg(node: ast.AST, scope: _Scope) -> bool:
    while isinstance(node, ast.Attribute):
        node = node.value
    return isinstance(node, ast.Name) and node.id in scope.arguments
