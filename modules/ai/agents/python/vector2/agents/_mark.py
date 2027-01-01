"""`@agent`: a method with an empty body becomes a POST route that runs an agent.
The whole run is made by the module (`agents.run/1`)."""

import dis
import inspect
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from typing import get_type_hints

from vector2 import Inject, StartupError, _costs, _engine, _loop, command
from vector2.agents._types import Agent, AgentQuestion, Memory, Step, Usage, Waiting


@dataclass(frozen=True, slots=True)
class AgentOptions:
    """What the module reads at the start. It checks every value there."""

    name: str
    instruct: str
    profile: str
    tools: tuple[str, ...]
    ask: tuple[str, ...]
    auto: tuple[str, ...]
    max_rounds: int
    seconds: int
    max_tokens: int
    max_output: int
    memory: int
    memory_by: str


def answer_of(cell: list) -> Agent:
    """`[id, agent, state, text, steps, [input, output, calls], waiting]`."""
    run, name, state, text, steps, usage, waiting = cell
    return Agent(run, name, state, text, tuple(Step(*step) for step in steps), Usage(*usage),
                 None if waiting is None else Waiting(*waiting))


async def _reference(self, question: str) -> None:
    """A body that is only a docstring, `...`, `pass` or `return None` compiles to this."""


def _code(fn: Callable) -> list[tuple[str, object]]:
    return [(step.opname, step.argval) for step in dis.get_instructions(fn)]


def _check_method(fn: Callable) -> None:
    """Exactly `async def (self, question: str) -> Agent` with an empty body."""
    where = fn.__qualname__
    if not inspect.iscoroutinefunction(fn):
        raise StartupError(f"{where}: an @agent method is `async def`")
    parameters = list(inspect.signature(fn).parameters.values())
    if [p.name for p in parameters] != ["self", "question"] or parameters[1].default is not inspect.Parameter.empty:
        raise StartupError(f"{where}: an @agent method takes exactly (self, question: str)")
    hints = get_type_hints(fn)
    if hints.get("question") is not str or hints.get("return") is not Agent:
        raise StartupError(f"{where}: write `question: str` and return `Agent`")
    if _code(fn) != _code(_reference):
        raise StartupError(f"{where}: an @agent method has an empty body. Remove the code; "
                           "use `instruct=` for the model.")


def _names(value: Sequence[str], key: str, where: str) -> tuple[str, ...]:
    if isinstance(value, str) or not all(isinstance(one, str) for one in value):
        raise StartupError(f'{where}: {key} is a list of names, such as {key}=["Orders.get"]')
    return tuple(value)


class _Declared:
    """Leaves two methods on the class: the route, and a hidden one with the mark
    of the module, which is how the module learns every agent before the port is open."""

    def __init__(self, route: Callable, options: AgentOptions):
        self._route = route
        self._options = options

    def __set_name__(self, owner: type, name: str) -> None:
        async def declared(self) -> None:
            raise NotImplementedError("the declaration of an agent is not run")

        declared.__name__ = f"_agent_{name}"
        declared.__qualname__ = f"{owner.__qualname__}._agent_{name}"
        declared.__module__ = owner.__module__
        declared.__vector_work__ = ("agents", self._options)
        setattr(owner, declared.__name__, declared)
        setattr(owner, name, self._route)


def agent[F: Callable](
    instruct: str, *, tools: Sequence[str] = (), profile: str = "", ask: Sequence[str] = (),
    auto: Sequence[str] = (), max_rounds: int = 6, seconds: int = 25, max_tokens: int = 50_000,
    max_output: int = 1024, path: str | None = None, allow: str | None = None,
    memory: Memory | None = None,
) -> Callable[[F], F]:
    """An agent with the rights of the user who asks.

    `tools` names what it may use: routes as "Class.method", and "rag:source". It
    has nothing else. A tool that changes something (a `@command`) waits for a yes,
    unless it is named in `auto`; a name in `ask` waits also when it only reads.
    `max_rounds` (1 to 16), `seconds` (1 to 600) and `max_tokens` end a run.
    Keep `seconds` under `[limits] request_deadline` (30 s by default): the request
    ends there, and the run then waits in `unfinished()` for `resume`.
    `memory=Memory()` gives a run the notes of its user; "memory:remember" in `tools`
    lets it keep one, after a yes unless it is in `auto`.
    """
    def decorate(fn: F) -> F:
        from vector2.agents import Agents

        _check_method(fn)
        where = fn.__qualname__
        if memory is not None and (not isinstance(memory, Memory) or not 1 <= memory.recall <= 50):
            raise StartupError(f"{where}: write memory=Memory(), with recall from 1 to 50")
        if memory is not None and memory.by not in ("newest", "meaning"):
            raise StartupError(f'{where}: Memory(by=) is "newest" or "meaning"')
        options = AgentOptions(
            where, instruct, profile, _names(tools, "tools", where), _names(ask, "ask", where),
            _names(auto, "auto", where), max_rounds, seconds, max_tokens, max_output,
            0 if memory is None else memory.recall, "newest" if memory is None else memory.by,
        )
        name = where

        async def handler(self, body, agents) -> Agent:
            args = (_loop.asker.get(), name, body.question)
            return answer_of(await _engine.module_ask("agents.run/1", args, None, ""))

        handler.__name__, handler.__qualname__, handler.__doc__ = fn.__name__, fn.__qualname__, fn.__doc__
        handler.__module__ = fn.__module__
        handler.__annotations__ = {"body": AgentQuestion, "agents": Inject[Agents], "return": Agent}

        return _Declared(command(path=path, allow=allow)(handler), options)

    return decorate


def _unknown_tools(units: Sequence[type], routes: set[str]) -> list[str]:
    """For `vector2 check`, in the words of the start: a tool that names no route. What
    another module gives, such as `rag:manuals`, is known only when that is open."""
    marks = (getattr(member, "__vector_work__", ("", None)) for unit in units for cls in unit.__mro__
             for member in vars(cls).values())
    return [f"agents: {options.name}: the app has no route {tool}. Write Class.method of a route, or rag:source."
            for module, options in marks if module == "agents"
            for tool in options.tools if ":" not in tool and tool not in routes]


_costs.on_check.append(_unknown_tools)
