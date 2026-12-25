"""The declarations of a project and their uses, read from the source.

An index lives in memory. A file is parsed again only when its bytes change, so
an answer is never older than the code.
"""

import ast
import hashlib
import re
from collections.abc import Iterator, Mapping
from dataclasses import dataclass, field
from functools import cached_property
from pathlib import Path, PurePosixPath

from vector2.devtools.checks import security
from vector2.devtools.mcp.project import (
    _EVENT, _FUNCTIONS, _JOB, _LISTEN, _OPERATIONS, _aliases, _credential_marker, _identifier, _marks, _ProjectFiles, _type,
)

_KINDS = {"vector2.unit": "unit", "vector2.provider": "provider", "vector2.rule": "rule",
          "dataclasses.dataclass": "dataclass", "vector2.settings": "settings", "vector2.contract": "contract",
          **dict.fromkeys(_OPERATIONS, "route"), **dict.fromkeys(_JOB, "job"), **dict.fromkeys(_LISTEN, "listener"),
          **dict.fromkeys(_EVENT, "event")}
_BASES = {"Model": "model", "Role": "role", "Can": "permissions"}
# `await client.call("Orders.refund", ...)` names an operation in a text.
_OPERATION = re.compile(r"[A-Z][A-Za-z0-9_]*\.[a-z_][A-Za-z0-9_]*")
_OPERATED = ("route", "job")
_ABOUT = 160
_MOST_HOPS = 8


@dataclass(frozen=True, slots=True)
class Symbol:
    """One declaration. `name` is its import path: `features.orders.unit.Orders.refund`."""

    name: str
    kind: str
    file: str
    line: int
    signature: str
    # The first line of its docstring.
    about: str
    # Changes when its own code changes, and not when a line above it moves.
    digest: str


@dataclass(frozen=True, slots=True)
class Use:
    """`user` uses `target`. Not `exact`: only the last name fits, the type is unknown."""

    user: str
    target: str
    file: str
    line: int
    exact: bool


@dataclass(frozen=True, slots=True)
class _Reference:
    """A name as it is written. `path` starts with a module, with "?" when nobody knows,
    or with "@" when it is an operation in a text."""

    user: str
    path: str
    line: int


@dataclass(frozen=True, slots=True)
class _File:
    module: str
    file: str
    symbols: tuple[Symbol, ...]
    references: tuple[_Reference, ...]
    # Names that this file imports, for `from features.orders import Orders`.
    aliases: Mapping[str, str]
    # Class to the names of its bases.
    bases: Mapping[str, tuple[str, ...]]
    # `Class.field` to the type of the field.
    types: Mapping[str, str]


class _CodeFiles(_ProjectFiles):
    most_entries, most_files, most_nodes = 40_000, 4_000, 2_000_000


@dataclass(frozen=True)
class CodeIndex:
    files: tuple[_File, ...]
    # Files that could not be read or parsed. Then "nobody uses it" is not certain.
    unread: int = 0
    _by_module: dict[str, _File] = field(init=False, repr=False, default_factory=dict)

    def __post_init__(self) -> None:
        self._by_module.update((one.module, one) for one in self.files)

    @cached_property
    def symbols(self) -> dict[str, Symbol]:
        return {symbol.name: symbol for one in self.files for symbol in one.symbols}

    @cached_property
    def uses(self) -> tuple[Use, ...]:
        found: dict[Use, None] = {}
        for one in self.files:
            for reference in one.references:
                for target, exact in self._targets(reference.path):
                    # A class does not use itself through its own methods.
                    if not f"{reference.user}.".startswith(f"{target}."):
                        found[Use(reference.user, target, one.file, reference.line, exact)] = None
        return tuple(found)

    @cached_property
    def _members(self) -> dict[str, list[str]]:
        """The last name of a member of a class, to all members with that name."""
        found: dict[str, list[str]] = {}
        for name in self.symbols:
            owner, _, last = name.rpartition(".")
            if owner in self.symbols:
                found.setdefault(last, []).append(name)
        return found

    def _targets(self, path: str) -> Iterator[tuple[str, bool]]:
        last = path.rpartition(".")[2]
        if path.startswith("@"):
            same = [name for name in self._members.get(last, ()) if name.endswith(f".{path[1:]}")]
            yield from ((name, len(same) == 1) for name in same if self.symbols[name].kind in _OPERATED)
            return
        target = self.resolve(path)
        if target is not None:
            yield target, True
        if path.startswith("?") or target is not None and self._is_untyped(target) and target != path:
            yield from ((name, False) for name in self._members.get(last, ()) if name != target)

    def _is_untyped(self, name: str) -> bool:
        """A value whose class is not written down, so what stands behind its dot is a guess."""
        return self.symbols[name].kind in ("field", "constant") and self._types.get(name) is None

    @cached_property
    def _types(self) -> dict[str, str]:
        return {name: kind for one in self.files for name, kind in one.types.items()}

    @cached_property
    def _bases(self) -> dict[str, tuple[str, ...]]:
        return {name: bases for one in self.files for name, bases in one.bases.items()}

    def resolve(self, path: str, hops: int = 0) -> str | None:
        """The declaration that `path` leads to, through re-exports, fields and base classes."""
        if hops > _MOST_HOPS or path.startswith("?"):
            return None
        if path in self.symbols:
            return path
        parts = path.split(".")
        for end in range(len(parts) - 1, 0, -1):
            start, rest = ".".join(parts[:end]), parts[end:]
            if (known := self.symbols.get(start)) is not None:
                return self._member(known, rest, hops) or start
            if (module := self._by_module.get(start)) is not None:
                if (alias := module.aliases.get(rest[0])) is None:
                    return None
                return self.resolve(".".join([alias, *rest[1:]]), hops + 1)
        return None

    def _member(self, owner: Symbol, rest: list[str], hops: int) -> str | None:
        """`rest` starts with a name that `owner` does not declare itself, or goes on behind its field."""
        if (kind := self._types.get(owner.name)) is not None:
            return self.resolve(".".join([kind, *rest]), hops + 1)
        for base in self._bases.get(owner.name, ()):
            if (above := self.resolve(base, hops + 1)) is not None and above != owner.name:
                found = self.resolve(".".join([above, *rest]), hops + 1)
                if found is not None and found != above:
                    return found
        return None


class Reader:
    """Reads the index of one project again and again, and parses only what changed."""

    def __init__(self, root: Path) -> None:
        self._root = root
        self._known: dict[tuple[str, bytes], _File] = {}

    def read(self, changes: Mapping[str, str] | None = None) -> CodeIndex:
        """The index now. `changes` (path to text) shows the project as it would be."""
        files = _CodeFiles(self._root)
        sources = {PurePosixPath(path.as_posix()): data for path, data in files}
        sources.update((PurePosixPath(path), text.encode()) for path, text in (changes or {}).items()
                       if path.endswith(".py"))
        found: dict[tuple[str, bytes], _File] = {}
        broken = 0
        for path, data in sorted(sources.items()):
            key = str(path), hashlib.sha256(data).digest()
            if (known := self._known.get(key)) is None:
                try:
                    known = _read(path, files.source(data)[1])
                except (SyntaxError, LookupError, ValueError, RecursionError):
                    broken += 1
                    continue
            found[key] = known
        self._known = found
        return CodeIndex(tuple(found.values()), broken + files.skipped + files.filtered)


def _read(path: PurePosixPath, tree: ast.Module) -> _File:
    parts = path.with_suffix("").parts
    module = ".".join(parts[:-1] if parts[-1] == "__init__" else parts)
    # Imports inside functions and `if TYPE_CHECKING:` count too.
    aliases = _aliases(list(ast.walk(tree)), Path(path))
    aliases.update((name, name) for node in ast.walk(tree) if isinstance(node, ast.Import)
                   for alias in node.names if not alias.asname and (name := alias.name.partition(".")[0]))
    reader = _Declarations(module, str(path), aliases, path.parts[0] == "tests")
    # A name of this file wins over an import with the same name.
    own = {name: f"{module}.{name}" for node in tree.body for name in _names(node)}
    reader.known = {**aliases, **own}
    for node in tree.body:
        reader.add(node, module)
    return _File(module, str(path), tuple(reader.symbols), tuple(dict.fromkeys(reader.references)), aliases,
                 reader.bases, reader.types)


def _names(node: ast.AST) -> Iterator[str]:
    """What a statement of a module or class declares."""
    if isinstance(node, ast.ClassDef | ast.FunctionDef | ast.AsyncFunctionDef):
        yield node.name
    elif isinstance(node, ast.Assign | ast.AnnAssign):
        yield from (target.id for target in security._targets(node) if isinstance(target, ast.Name))
    elif isinstance(node, ast.TypeAlias):
        yield node.name.id


class _Declarations:
    def __init__(self, module: str, file: str, aliases: dict[str, str], tests: bool) -> None:
        self.module, self.file, self.aliases, self.tests = module, file, aliases, tests
        self.known: dict[str, str] = {}
        self.symbols: list[Symbol] = []
        self.references: list[_Reference] = []
        self.bases: dict[str, tuple[str, ...]] = {}
        self.types: dict[str, str] = {}

    def add(self, node: ast.stmt, owner: str) -> None:
        names = list(_names(node))
        if not names:
            # An `if`, a call or an import of the module itself.
            self._refer(node, owner, {})
            return
        for each in names:
            name = f"{owner}.{each}"
            if isinstance(node, ast.ClassDef):
                self._class(node, name)
            elif isinstance(node, _FUNCTIONS):
                self._function(node, name, owner)
            else:
                self._value(node, name, owner)

    def _class(self, node: ast.ClassDef, name: str) -> None:
        bases = [security._resolve(base, self.known) for base in node.bases]
        self.bases[name] = tuple(bases)
        kind = self._kind(node.decorator_list) or next(
            (_BASES[_last(base)] for base in bases if base.startswith("vector2.") and _last(base) in _BASES), "class")
        self._symbol(node, name, kind, f"class {_identifier(node.name)}({', '.join(_last(base) for base in bases)})"
                     if bases else f"class {_identifier(node.name)}")
        for part in (*node.decorator_list, *node.bases, *node.keywords):
            self._refer(part, name, {})
        for child in node.body:
            self.add(child, name)

    def _function(self, node: ast.FunctionDef | ast.AsyncFunctionDef, name: str, owner: str) -> None:
        method = owner != self.module
        kind = self._kind(node.decorator_list) or (
            "test" if self.tests and node.name.startswith("test") else "method" if method else "function")
        self._symbol(node, name, kind, _signature(node))
        self._refer(node, name, self._locals(node, owner if method else None))

    def _value(self, node: ast.stmt, name: str, owner: str) -> None:
        value, hint = getattr(node, "value", None), getattr(node, "annotation", None)
        call = value
        while isinstance(call, ast.Call | ast.Attribute):
            call = call.func if isinstance(call, ast.Call) else call.value
        native = security._resolve(call, self.known) in _OPERATIONS if isinstance(call, ast.Name) else False
        kind = "route" if native else "field" if owner != self.module else "constant"
        if hint is not None and (known := self._hint(hint)):
            self.types[name] = known
        shown = _identifier(name.rpartition(".")[2])
        self._symbol(node, name, kind, f"{shown}: {_type(hint)}" if hint is not None else shown)
        self._refer(node, name, {})

    def _kind(self, decorators: list[ast.expr]) -> str | None:
        return next((_KINDS[mark] for mark in sorted(_marks(decorators, self.aliases)) if mark in _KINDS), None)

    def _symbol(self, node: ast.stmt, name: str, kind: str, signature: str) -> None:
        about = ""
        if isinstance(node, ast.ClassDef | ast.FunctionDef | ast.AsyncFunctionDef):
            about = (ast.get_docstring(node) or "").partition("\n")[0][:_ABOUT]
        if _credential_marker(about):
            about = ""
        digest = hashlib.sha256(ast.dump(node).encode()).hexdigest()
        self.symbols.append(Symbol(name, kind, self.file, node.lineno, signature, about, digest))

    def _hint(self, hint: ast.expr | None) -> str | None:
        """The class behind an annotation: `Orders`, `Orders | None`, `Annotated[Orders, ...]`, "Orders"."""
        match hint:
            case ast.Constant(value=str(text)):
                try:
                    return self._hint(ast.parse(text, mode="eval").body)
                except SyntaxError:
                    return None
            case ast.BinOp(left=left, right=right):
                return self._hint(left if isinstance(right, ast.Constant) and right.value is None else right)
            case ast.Subscript(value=ast.Name(id="Annotated"), slice=ast.Tuple(elts=[first, *_])):
                return self._hint(first)
            case ast.Subscript(value=inner):
                return self._hint(inner)
            case ast.Name() | ast.Attribute():
                return security._resolve(hint, self.known) or None
        return None

    def _locals(self, node: ast.FunctionDef | ast.AsyncFunctionDef, owner: str | None) -> dict[str, str]:
        """Names inside a function whose class is written down: parameters and `x = Orders(...)`."""
        params = [*node.args.posonlyargs, *node.args.args, *node.args.kwonlyargs]
        # A parameter without a type hides a name of the module.
        found = {param.arg: self._hint(param.annotation) or "?" for param in params}
        if owner is not None and params and not {"staticmethod"} & _marks(node.decorator_list, {}):
            found[params[0].arg] = owner
        for child in ast.walk(node):
            if isinstance(child, ast.Assign | ast.AnnAssign):
                made = child.value.value if isinstance(child.value, ast.Await) else child.value
                hint = self._hint(getattr(child, "annotation", None))
                if hint is None and isinstance(made, ast.Call) and _last(security._name(made.func))[:1].isupper():
                    hint = self._hint(made.func)
                for target in security._targets(child):
                    if isinstance(target, ast.Name):
                        same = found.get(target.id, hint) == hint
                        found[target.id] = hint if hint and same else "?"
        return found

    def _refer(self, node: ast.AST, user: str, local: dict[str, str]) -> None:
        """Every dotted name below `node`, longest first, so `a.b.c` is one reference."""
        if isinstance(node, ast.Import | ast.ImportFrom):
            return
        if isinstance(node, ast.Attribute | ast.Name):
            names, inner = [], node
            while isinstance(inner, ast.Attribute):
                names.append(inner.attr)
                inner = inner.value
            if isinstance(inner, ast.Name):
                start = local.get(inner.id) or self.known.get(inner.id)
                if start == "?" or start is None:
                    path = f"?.{names[0]}" if names else None
                else:
                    path = ".".join([start, *reversed(names)])
            else:
                path = f"?.{names[0]}"
                self._refer(inner, user, local)
            if path is not None:
                self.references.append(_Reference(user, path, node.lineno))
            return
        if isinstance(node, ast.Constant):
            if isinstance(node.value, str) and _OPERATION.fullmatch(node.value):
                self.references.append(_Reference(user, f"@{node.value}", node.lineno))
            return
        for child in ast.iter_child_nodes(node):
            self._refer(child, user, local)


def _last(name: str) -> str:
    return _identifier(name.rpartition(".")[2]) if name else ""


def _signature(node: ast.FunctionDef | ast.AsyncFunctionDef) -> str:
    """Names and types only: a default value could be a secret."""
    def one(param: ast.arg, optional: bool) -> str:
        kind = _type(param.annotation)
        return _identifier(param.arg) + (f": {kind}" if kind else "") + (" = ..." if optional else "")

    args = node.args
    plain = [*args.posonlyargs, *args.args]
    first = len(plain) - len(args.defaults)
    shown = [one(param, at >= first) for at, param in enumerate(plain)]
    if args.vararg:
        shown.append("*" + one(args.vararg, False))
    elif args.kwonlyargs:
        shown.append("*")
    shown += [one(param, default is not None) for param, default in zip(args.kwonlyargs, args.kw_defaults)]
    if args.kwarg:
        shown.append("**" + one(args.kwarg, False))
    word = "async def" if isinstance(node, ast.AsyncFunctionDef) else "def"
    returns = _type(node.returns)
    return f"{word} {_identifier(node.name)}({', '.join(shown)})" + (f" -> {returns}" if returns else "")
