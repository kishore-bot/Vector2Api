"""Read once, at the start: whether a function only hands its parameters on, as
`return await self.a.b(x, caller.user_id)`. The engine then answers its route without running it.

Every function here gives its result, or a text: why Python has to run. In doubt
it is a text."""

import dataclasses
import dis
import inspect
import sys
import types
import typing

from vector2 import Caller
from vector2.errors import StartupError

_SHAPE = "its body is not only `return await self.a.b(parameters)`"
_VARIES = inspect.CO_VARARGS | inspect.CO_VARKEYWORDS
_KINDS = _VARIES | inspect.CO_COROUTINE | inspect.CO_GENERATOR | inspect.CO_ASYNC_GENERATOR
_HAS_DOC = 0x4000000
# The only attribute of a parameter that may be handed on.
_USER = ".user_id"


def layer(function):
    """`(attribute, method, positional, named)` of a function that only forwards."""
    if not isinstance(function, types.FunctionType):
        return "it is not a plain function"
    name = function.__qualname__
    marks = function.__dict__
    if "__wrapped__" in marks or "__vector_direct__" in marks or any(not key.startswith("__vector_") for key in marks):
        return f"{name} has a decorator"
    code = function.__code__
    if not code.co_flags & inspect.CO_COROUTINE or code.co_flags & _VARIES:
        return f"{name} is not an async def with plain parameters"
    if code.co_freevars or code.co_cellvars or not code.co_argcount:
        return f"{name}: {_SHAPE}"
    found = _read(code)
    if found is None or not _same(code, found):
        return f"{name}: {_SHAPE}"
    _, attribute, method, positional, named = found
    # `caller.user_id` hands on the parameter `caller`; `passes` looks at its type.
    handed = [value.removesuffix(_USER) for value in (*positional, *(value for _, value in named))]
    own = code.co_varnames[1 : code.co_argcount + code.co_kwonlyargcount]
    if len(handed) != len(own) or set(handed) != set(own):
        return f"{name} does not hand on each of its parameters once"
    return attribute, method, positional, named


def _read(code):
    """What the call looks like. Only a guess: `_same` proves it."""
    attributes, loaded, keywords = [], [], ()
    for one in dis.get_instructions(code):
        if one.opname == "LOAD_ATTR":
            if len(attributes) < 2:
                attributes.append(one.argval)
            elif one.argval == "user_id" and len(loaded) > 1:
                loaded[-1] += _USER
            else:
                return None
        elif one.opname.startswith("LOAD_FAST"):
            loaded.extend(one.argval if isinstance(one.argval, tuple) else (one.argval,))
        elif one.opname == "LOAD_CONST" and isinstance(one.argval, tuple):
            keywords = one.argval
        elif one.opname in ("CALL", "CALL_KW"):
            break
    else:
        return None
    if len(attributes) != 2 or not loaded or loaded[0] != code.co_varnames[0] or len(keywords) > len(loaded) - 1:
        return None
    values = loaded[1:]
    split = len(values) - len(keywords)
    return loaded[0], attributes[0], attributes[1], tuple(values[:split]), tuple(zip(keywords, values[split:]))


def _documented(code):
    """Whether its first constant is a docstring. Python 3.13 has no flag for it, and
    keeps that place in every function."""
    if sys.version_info >= (3, 14):
        return bool(code.co_flags & _HAS_DOC)
    return bool(code.co_consts) and isinstance(code.co_consts[0], str)


def _same(code, found):
    """Compiles the forwarding function that was guessed and compares what runs."""
    own, attribute, method, positional, named = found
    names = code.co_varnames[: code.co_argcount + code.co_kwonlyargcount]
    used = [*names, attribute, method, *(key for key, _ in named)]
    if any(not one.isidentifier() or one.startswith("__") for one in used):
        return False
    parameters = list(names[: code.co_argcount])
    if code.co_posonlyargcount:
        parameters.insert(code.co_posonlyargcount, "/")
    if code.co_kwonlyargcount:
        parameters += ["*", *names[code.co_argcount :]]
    arguments = ", ".join([*positional, *(f"{key}={value}" for key, value in named)])
    document = '    "d"\n' if _documented(code) else ""
    source = f"async def f({', '.join(parameters)}):\n{document}    return await {own}.{attribute}.{method}({arguments})\n"
    try:
        module = compile(source, "<forward>", "exec", dont_inherit=True)
    except SyntaxError:
        return False
    wanted = next(one for one in module.co_consts if isinstance(one, types.CodeType))
    return _parts(code) == _parts(wanted)


def _parts(code):
    """What runs, the same however the call is laid out over lines: the compiler
    loads two names at once only when they stand on one line."""
    steps = []
    for one in dis.get_instructions(code):
        if one.opcode in dis.hasjump:
            steps.append((one.opname, None))
        elif one.opname.startswith("LOAD_FAST") and isinstance(one.argval, tuple):
            single = one.opname.rpartition("_LOAD_FAST")[0]
            steps.extend((single, name) for name in one.argval)
        else:
            steps.append((one.opname, one.argval))
    constants = code.co_consts[1:] if _documented(code) else code.co_consts
    handled = tuple((one.depth, one.lasti) for one in dis.Bytecode(code).exception_entries)
    return (
        steps, handled, code.co_names, constants, code.co_varnames, code.co_argcount,
        code.co_posonlyargcount, code.co_kwonlyargcount, code.co_flags & _KINDS,
    )


def part(holder, attribute):
    """The object in `self.<attribute>`, read without running code of the app."""
    cls = type(holder)
    if cls.__getattribute__ is not object.__getattribute__:
        return f"{cls.__name__} has its own __getattribute__"
    own = getattr(holder, "__dict__", {})
    above = type(inspect.getattr_static(cls, attribute, None))
    if attribute not in own or hasattr(above, "__set__") or hasattr(above, "__delete__"):
        return f"self.{attribute} is not a plain attribute of {cls.__name__}"
    return (own[attribute],)


def method(holder, name):
    """The function that `holder.<name>(...)` runs."""
    cls = type(holder)
    if cls.__getattribute__ is not object.__getattribute__:
        return f"{cls.__name__} has its own __getattribute__"
    if name in getattr(holder, "__dict__", {}):
        return f"{name} is set on the object itself"
    return found_on(cls, name)


def found_on(cls, name):
    found = inspect.getattr_static(cls, name, None)
    if not isinstance(found, types.FunctionType):
        return f"{cls.__name__}.{name} is not a plain method"
    return found


def passes(outer, inner, positional, named):
    """For each parameter of `inner`, `(place, user)`: the parameter of `outer` that
    fills it, and whether only its `user_id` does."""
    signature = inspect.signature(inner)
    loose = (inspect.Parameter.VAR_POSITIONAL, inspect.Parameter.VAR_KEYWORD)
    if any(one.kind in loose for one in signature.parameters.values()):
        return f"{inner.__qualname__} takes *args or **kwargs"
    try:
        bound = signature.bind(None, *positional, **dict(named))
    except TypeError:
        return f"the call does not fit {inner.__qualname__}"
    if len(bound.arguments) != len(signature.parameters):
        return f"a parameter of {inner.__qualname__} is left to its default"
    handed = [bound.arguments[one] for one in signature.parameters][1:]
    try:
        above, below = (typing.get_type_hints(one, include_extras=True) for one in (outer, inner))
    except Exception:
        return f"the types of {inner.__qualname__} cannot be read"
    own = outer.__code__.co_varnames[1 : outer.__code__.co_argcount + outer.__code__.co_kwonlyargcount]
    places = []
    for target, source in zip(list(signature.parameters)[1:], handed):
        name = source.removesuffix(_USER)
        user = name != source
        if target not in below or name not in above:
            return f"{source} has another type in {inner.__qualname__}"
        given, wanted = _bare(above[name]), _bare(below[target])
        # Decided by the type, never by the name: a body may have a `user_id` too.
        if user and (given is not Caller or wanted is not str):
            return f"{source} is not the user_id of a Caller handed to a str of {inner.__qualname__}"
        if not user and given != wanted:
            return f"{source} has another type in {inner.__qualname__}"
        places.append((own.index(name), user))
    if "return" not in above or above["return"] != below.get("return"):
        # Python answers, and sends the promised fields alone. What can never fit is said now.
        if (wrong := _misfit(above.get("return"), below.get("return"), set())) is not None:
            raise StartupError(f"{outer.__qualname__} promises {wrong} that {inner.__qualname__} answers. "
                               "Add it there, or remove it from the promised class.")
        return f"{inner.__qualname__} answers another type"
    if _runs_code(above["return"], set()):
        return "the answer's class has code of its own, such as __post_init__"
    return tuple(places)


def _misfit(promised, given, seen):
    """The first field of `promised` that a value of `given` can never have, as words for
    an error. None: it may fit; the answer is checked when it is made."""
    promised, given = _inside(promised), _inside(given)
    if typing.get_origin(promised) is not None or promised is given or (promised, given) in seen:
        return None
    if not (dataclasses.is_dataclass(promised) and dataclasses.is_dataclass(given)) or not isinstance(given, type):
        return None
    seen.add((promised, given))
    try:
        wanted, had = (typing.get_type_hints(one) for one in (promised, given))
    except Exception:
        return None
    for one in dataclasses.fields(promised):
        if one.name not in had:
            if not hasattr(given, one.name):
                return f"{promised.__name__}.{one.name}, a field that is not in the {given.__name__}"
            continue
        ours, theirs = _inside(wanted[one.name]), _inside(had[one.name])
        if dataclasses.is_dataclass(ours):
            if (wrong := _misfit(ours, theirs, seen)) is not None:
                return wrong
        elif isinstance(ours, type) and isinstance(theirs, type) and ours is not theirs and not (ours is float and theirs is int):
            return f"{promised.__name__}.{one.name} as {ours.__name__}, another type than in the {given.__name__}"
    return None


def _inside(hint):
    """The type that a list or a `| None` holds, without the marks of `Annotated`."""
    while True:
        hint = _bare(hint)
        members = [one for one in typing.get_args(hint) if one is not type(None)]
        if len(members) == 1 and typing.get_origin(hint) in (list, typing.Union, types.UnionType):
            hint = members[0]
        else:
            return hint


def _bare(hint):
    """The type without the marks of `Annotated`, which only check at the border."""
    return typing.get_args(hint)[0] if typing.get_origin(hint) is typing.Annotated else hint


def _runs_code(hint, seen):
    """Whether building a value of `hint` in Python runs code that could change it."""
    if any(_runs_code(one, seen) for one in typing.get_args(hint)):
        return True
    base = typing.get_origin(hint) or hint
    if not isinstance(base, type) or not dataclasses.is_dataclass(base) or base in seen:
        return False
    seen.add(base)
    made = getattr(base.__init__, "__code__", None)
    if hasattr(base, "__post_init__") or base.__new__ is not object.__new__ or made is None or made.co_filename != "<string>":
        return True
    try:
        hints = typing.get_type_hints(base, include_extras=True)
    except Exception:
        return True
    return any(_runs_code(one, seen) for one in hints.values())
