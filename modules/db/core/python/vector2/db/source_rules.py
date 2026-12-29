"""The rules of the source check: which `ast` nodes a plan may have, the names
that are clocks, random values or plain helpers, and the text of each refusal.
Every text names what to write instead, and the rule it breaks (traps.md)."""

import ast

# Nodes that are never allowed in a plan body: construct, rule, what to write instead.
FORBIDDEN: dict[type, tuple[str, str, str]] = {
    ast.If: ("if", "plan-if", "check(cond, Error(...)) for an error; where=[...] for a filter; optional(...) for an optional filter"),
    ast.IfExp: ("if ... else", "plan-if", "check(cond, Error(...)) or where=[...]"),
    ast.While: ("while", "plan-loop", "find(...) for rows; a plan has no loops"),
    ast.For: ("for", "plan-loop", "find(...) for rows, or add([X(...) for n in new.ids]) for a list"),
    ast.AsyncFor: ("async for", "plan-loop", "find(...) for rows"),
    ast.Try: ("try", "plan-try", "get(...) is NotFound for a missing row; check(...) for a failed rule"),
    ast.TryStar: ("try", "plan-try", "get(...) is NotFound for a missing row; check(...) for a failed rule"),
    ast.With: ("with", "plan-with", "a plan has no context manager"),
    ast.AsyncWith: ("async with", "plan-with", "a plan has no context manager"),
    ast.Raise: ("raise", "plan-raise", "check(cond, Error(...)) raises when cond is false"),
    ast.Assert: ("assert", "plan-raise", "check(cond, Error(...))"),
    ast.Await: ("await", "plan-await", "a plan is one step per word; keep the route async def and call the @db function with await in the route"),
    ast.Lambda: ("lambda", "plan-call", "a plan has no lambda; name a @db function"),
    ast.Yield: ("yield", "plan-yield", "return the answer"),
    ast.YieldFrom: ("yield", "plan-yield", "return the answer"),
    ast.Global: ("global", "plan-global", "pass the value as an argument, or use a constant"),
    ast.Nonlocal: ("nonlocal", "plan-global", "pass the value as an argument, or use a constant"),
    ast.NamedExpr: (":=", "plan-assign", "one name per line: x = ..."),
    ast.AugAssign: ("+=", "plan-assign", "one name per line: x = x + 1"),
    ast.AnnAssign: ("x: int = ...", "plan-assign", "one name per line: x = ..."),
    ast.Delete: ("del", "plan-assign", "remove(...) deletes rows"),
    ast.Starred: ("*", "plan-call", "name every value of the call"),
    ast.Subscript: ("[...]", "plan-index", "use a field of the argument, not an index"),
    ast.Slice: ("[a:b]", "plan-index", "use a field of the argument, not a slice"),
    ast.Dict: ("{...}", "plan-dict", "a model object or a result class with the fields"),
    ast.Set: ("{...}", "plan-dict", "a list or a tuple"),
    ast.SetComp: ("{... for ...}", "plan-loop", "a plan has no loops"),
    ast.DictComp: ("{... for ...}", "plan-loop", "a plan has no loops"),
    ast.GeneratorExp: ("(... for ...)", "plan-loop", "add([X(...) for n in new.ids]) is the only loop"),
    ast.Import: ("import", "plan-import", "import at the top of the module"),
    ast.ImportFrom: ("import", "plan-import", "import at the top of the module"),
    ast.FunctionDef: ("def", "plan-call", "a plan has no nested functions; name a @db function"),
    ast.AsyncFunctionDef: ("async def", "plan-call", "a plan has no nested functions"),
    ast.ClassDef: ("class", "plan-call", "a plan has no nested classes"),
    ast.Match: ("match", "plan-if", "check(cond, Error(...)) or a separate @db function"),
    ast.BoolOp: ("and / or", "plan-bool", "use & for and, | for or on conditions"),
}

# An operator that Python evaluates on a value, and SQL does differently, or that has no meaning here.
FORBIDDEN_OPS: dict[type, tuple[str, str, str]] = {
    ast.Div: ("/", "plan-div", "division differs between Python and SQL; use a word or a constant"),
    ast.FloorDiv: ("//", "plan-div", "division differs between Python and SQL; use a word or a constant"),
    ast.Mod: ("%", "plan-div", "modulo differs between Python and SQL; use a word or a constant"),
    ast.Pow: ("**", "plan-div", "a power is not a plan operator; use a constant"),
    ast.Not: ("not", "plan-bool", "use ~ on a condition"),
    ast.Is: ("is", "plan-is", "`is` is always the same answer in a plan; use given(...) or optional(...) for a filter"),
    ast.IsNot: ("is not", "plan-is", "`is not` is always the same answer in a plan; use optional(...) for a filter"),
    ast.In: ("in", "plan-in", "Column.in_(list) for a column; check(...) for a rule on values"),
    ast.NotIn: ("not in", "plan-in", "Column.in_(list) with ~ for a column"),
}

ALLOWED_COMPARE = (ast.Eq, ast.NotEq, ast.Lt, ast.LtE, ast.Gt, ast.GtE)
ALLOWED_BINOP = (ast.Add, ast.Sub, ast.Mult, ast.BitAnd, ast.BitOr)
ALLOWED_UNARY = (ast.USub, ast.Invert)

# Names that read the clock or make random values: once at startup, the same for every request.
CLOCK = {"utcnow", "today", "time", "monotonic", "perf_counter", "time_ns", "sleep", "now", "localtime"}
RANDOM = {"uuid1", "uuid3", "uuid4", "uuid5", "uuid", "random", "randint", "randrange", "choice", "shuffle",
          "token_hex", "token_urlsafe", "token_bytes", "secrets", "getrandbits"}

# Methods that a column, a row or a condition has, and that a plan may call.
METHODS = {"desc", "asc", "in_", "contains", "starts_with", "search"}

# Builtins that are pure on constants. With any other argument they would read a stand-in.
PURE_BUILTINS = {"tuple", "frozenset", "str", "int", "float", "bool"}

def clock_or_random(name: str) -> tuple[str, str, str] | None:
    if name in RANDOM:
        return (f"{name}()", "plan-random", "a random value at startup would serve every request. The database makes keys: use key() on the model")
    if name in CLOCK:
        return (f"{name}()", "plan-clock", "now() for the time of the request")
    return None
