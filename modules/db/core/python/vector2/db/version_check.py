"""For `vector2 check`: a version that is compared in Python's words, on a row that
was read without `lock=True`, in a `@db` function that then writes. Another
request may change the row between the comparison and the write.

Only the plain form is told: `row = get(Model, key)`, later `check(row.field == x, ...)`
on its `version()` field, later a write. Any other form is left out, because it
cannot be told surely."""

import ast
import inspect
import textwrap

_WRITES = ("add", "change", "put_new", "remove", "save", "set_many")


def check(units, locked=()):
    """`(file, line, text)` of each such comparison in the `@db` methods of the
    classes. `locked`: the classes that a command with `lock=` reaches; such a
    command runs one at a time, so their methods are left out."""
    from vector2 import db
    from vector2.db.decorator import DECLARED_ATTR
    from vector2.db.model import decl_of

    words = {name: getattr(db, name) for name in ("check", "get")}
    words |= {name: getattr(db.words_write, name) for name in _WRITES}

    def version_of(model):
        try:
            made = decl_of(model).made
        except TypeError:
            return None
        return next((name for name, by in made.items() if by == "version"), None)

    found, seen, skipped = [], set(), set(locked)
    for unit in units:
        for cls in unit.__mro__:
            if cls in skipped:
                continue
            for member in vars(cls).values():
                declared = getattr(member, DECLARED_ATTR, None)
                if declared is None or declared.function.__qualname__ in seen:
                    continue
                seen.add(declared.function.__qualname__)
                found += compared(declared.function, words, version_of)
    return sorted(found)


def compared(function, words, version_of):
    """The findings of one function. `words`: what each word of `vector2.db` is, so a
    function of the app with the same name is not taken for it. `version_of(model)`:
    the name of its `version()` field, or None."""
    try:
        lines, first = inspect.getsourcelines(function)
        body = ast.parse(textwrap.dedent("".join(lines))).body[0].body
    except (OSError, TypeError, SyntaxError, IndexError, AttributeError):
        return []
    scope = function.__globals__

    def word(node):
        if not isinstance(node, ast.Call) or not isinstance(node.func, ast.Name):
            return None
        meant = scope.get(node.func.id)
        return next((name for name, one in words.items() if one is meant), None)

    def model_of(node):
        return scope.get(node.id) if isinstance(node, ast.Name) else None

    rows, open_checks, found = {}, [], []
    for statement in body:
        value = getattr(statement, "value", None)
        called = word(value)
        if isinstance(statement, (ast.Assign, ast.AnnAssign)):
            targets = statement.targets if isinstance(statement, ast.Assign) else [statement.target]
            for target in targets:
                if isinstance(target, ast.Name):
                    rows.pop(target.id, None)
            unlocked = called == "get" and all(one.arg != "lock" or _false(one.value) for one in value.keywords)
            if unlocked and value.args and len(targets) == 1 and isinstance(targets[0], ast.Name):
                rows[targets[0].id] = model_of(value.args[0])
        if called == "check" and value.args:
            test = value.args[0]
            if isinstance(test, ast.Compare) and len(test.ops) == 1 and isinstance(test.ops[0], (ast.Eq, ast.NotEq)):
                for side in (test.left, test.comparators[0]):
                    if isinstance(side, ast.Attribute) and isinstance(side.value, ast.Name):
                        model = rows.get(side.value.id)
                        if model is not None and side.attr == version_of(model):
                            open_checks.append((test.lineno, model, f"{side.value.id}.{side.attr}"))
        if called in _WRITES:
            guarded = called == "save" and any(one.arg == "version" for one in value.keywords)
            if guarded:
                # The write itself refuses an older version.
                written = model_of(value.args[0]) if value.args else None
                open_checks = [one for one in open_checks if one[1] is not written]
                continue
            for line, _, text in open_checks:
                found.append((function.__code__.co_filename, first + line - 1, (
                    f"{function.__qualname__} compares {text} without a lock and then writes: another request "
                    "can change the row in between. Read it with get(..., lock=True), or pass version= to save().")))
            open_checks = []
    return found


def _false(node):
    return isinstance(node, ast.Constant) and node.value is False
