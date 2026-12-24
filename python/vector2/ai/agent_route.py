"""`@agent_route`: an agent as a unit route, with local and remote tools, approval pauses and an audit log.

    @unit
    class Desk:
        @agent_route(tools=["orders.list", "orders.refund", "weather.forecast"],
                     approve=["orders.refund"], instruct="...", allow="desk:run")
        async def help(self, task: str) -> AgentAnswer:
            \"\"\"Public docs text.\"\"\"

The model plans through `model_planner` and the `[ai]` gateway. A local tool runs in this process with
the engine's checks (`agent_local.LocalTools`). A remote tool goes through `Connections`. Every call
writes its audit row before it runs and its outcome row after (`agent_store`). A call listed in
`approve` pauses the run: its state, observations and remaining budgets are stored, and the client
gets a `waiting` answer with the run id. `continue_run` resumes it as the original user, after a
reviewer approves that exact call (see `agent_units`). No transaction or connection is held while
the model runs.

A run that stops with a call that may have run ends `unknown`. A run whose lease expired while it was
running ends `unknown` too, and is never planned again.
"""

import asyncio
import dataclasses
import inspect
import json
import logging
import math
import re
from collections.abc import Callable
from hashlib import sha256
from time import monotonic
from typing import Annotated, Literal
from uuid import uuid4

from vector2.ai import run as budget
from vector2.ai.agent_decl import Agent, _observation, model_planner
from vector2.ai.agent_local import LocalTools, from_app, tool_name
from vector2.ai.agent_store import (
    LEASE_GRACE_SECONDS,
    AgentStore,
    ApprovalRow,
    digest_of,
    named_fields,
)
from vector2.ai.connect import Connections
from vector2.ai.gateway import AI
from vector2.ai.knowledge import _empty_body
from vector2.ai.tool_rules import Only, checked_rules
from vector2.core.errors import (
    Conflict,
    DeadlineExceeded,
    Forbidden,
    StartupError,
    VectorError,
)
from vector2.core.types import hints
from vector2.core.unit import (
    AGENT_ROUTE_MARK,
    READ_METHODS,
    Caller,
    Inject,
    MaxLen,
    _mark,
)
from vector2.data.db import Db
from vector2.runtime.scope import seconds

AGENT_ROUTE = AGENT_ROUTE_MARK
AGENT_UNITS = "__vector_agent_units__"
log = logging.getLogger("vector2.ai")
_NAME = re.compile(r"[a-z][a-z0-9_.]{0,63}")
_AGENT = re.compile(r"[a-z][a-z0-9_]{0,63}")
_KEEP = 16
_MAX_TOOL_NAME = 128
_MAX_ERROR = 512
_LIMIT_TEXT = "The agent reached its step, tool or token limit."
_TIME_TEXT = "The agent ran out of time."
_UNKNOWN_TEXT = (
    "A tool call may have run and its result is not known, so the run has stopped."
)


@dataclasses.dataclass(frozen=True, slots=True)
class Task:
    """The request body of an agent route. The task is the only field."""

    task: Annotated[str, MaxLen(4096)]


@dataclasses.dataclass(frozen=True, slots=True)
class Waiting:
    """A tool call that waits for a reviewer. `arguments` is JSON text, shown only to people who may review."""

    run: str
    step: int
    tool: str
    arguments: str
    expires_at: str


@dataclasses.dataclass(frozen=True, slots=True)
class AgentAnswer:
    """`done` with the text. `waiting` with the run id and what waits. `refused` or `unknown` when the run stopped."""

    status: Literal["done", "waiting", "refused", "unknown"]
    text: str
    run: str | None
    waiting: tuple[Waiting, ...]


class _Pause(Exception):
    """Raised from the reviewer hook to stop `Agent.run` at an approval. The run is stored by then."""


class _Unknown(Exception):
    """A tool call timed out or was interrupted after it may have run. Its unknown row is written; the run stops."""


class AgentRoute:
    """A declared agent. `bind` attaches the app's operations and connections at startup."""

    def __init__(
        self,
        *,
        name: str,
        tools: tuple[str, ...],
        approve: tuple[str, ...],
        rules: tuple[Only, ...],
        instruction: str,
        allow: str,
        steps: int,
        tool_calls: int,
        tokens: int,
        deadline: float,
        fields: tuple[str, ...],
        run_ttl: int,
        approval: int,
    ):
        self.name, self.tools, self.approve = name, tools, approve
        self.rules = rules
        self.instruction, self.allow = instruction, allow
        self.steps, self.tool_calls, self.tokens, self.deadline = (
            steps,
            tool_calls,
            tokens,
            deadline,
        )
        self.fields, self.run_ttl, self.approval = fields, run_ttl, approval
        self.local: LocalTools | None = None
        self.remote: frozenset[str] = frozenset()
        self._connections: Connections | None = None

    def bind(
        self,
        compiled,
        connections: Connections | None,
        where: str,
        *,
        refused_ops: frozenset[str],
        refused_units: frozenset[str],
    ) -> None:
        """Startup check: each tool is a local operation of the app or a declared remote tool, and nothing else."""
        remote = (
            frozenset(connections.names()) if connections is not None else frozenset()
        )
        local_names = tuple(name for name in self.tools if name not in remote)
        app_names = {tool_name(op.name) for op in compiled}
        missing = [name for name in local_names if name not in app_names]
        if missing:
            raise StartupError(
                f"{where}: {missing[0]} is not an operation of this app. Remote tools need a [connect] "
                "section or a Connections instance, which the app reads at startup."
            )
        if connections is not None:
            connections.check_local(local_names)
        for name in self.approve:
            if name not in self.tools:
                raise StartupError(
                    f"{where}: approve= names {name}, which is not in tools=."
                )
        self.local = from_app(
            compiled, local_names, refused_ops=refused_ops, refused_units=refused_units
        )
        self.remote = frozenset(self.tools) - frozenset(local_names)
        self._connections = connections
        for name in self.tools:
            if name in self.approve:
                continue
            op = self.local.operation(name)
            if name in self.remote or (op is not None and op.method not in READ_METHODS):
                log.warning(
                    "%s: %s is in tools= but not in approve=, so it runs without a reviewer.",
                    where,
                    name,
                )

    async def schemas(self) -> tuple[dict, ...]:
        remote = await self._connections.schemas(names=self.remote) if self.remote else ()
        return (*self.local.schemas(), *remote)

    def fingerprint(self, schemas) -> str:
        """Changes when a tool is removed, its schema changes, or the agent's declaration changes."""
        definition = [
            self.name,
            sorted(self.tools),
            sorted(self.approve),
            self.allow,
            sha256(self.instruction.encode("utf-8")).hexdigest(),
            list(schemas),
        ]
        if self.rules:
            definition.append([rule._definition() for rule in self.rules])
        if self.remote:
            definition.append(self._connections._pins_for(self.remote))
        text = json.dumps(
            definition,
            sort_keys=True,
            ensure_ascii=False,
            allow_nan=False,
        )
        return sha256(text.encode("utf-8")).hexdigest()


class _Session:
    """One request's view of one run: who asked, the stored state, and what the run may call."""

    def __init__(
        self,
        *,
        route: AgentRoute,
        store: AgentStore,
        ai: AI,
        who: Caller,
        run_id: str,
        task: str,
        owner: str,
        fingerprint: str,
        schemas: tuple[dict, ...],
        steps: int,
        tool_calls: int,
        tokens: int,
        segment: int,
        observations: list,
        step: int,
        version: int | None,
        deadline_at: float,
    ):
        self.route, self.store, self.ai = route, store, ai
        self.who, self.run_id, self.task, self.owner = who, run_id, task, owner
        self.fingerprint, self.schemas = fingerprint, schemas
        self.steps, self.tool_calls, self.tokens = steps, tool_calls, tokens
        self.segment, self.observations, self.step, self.version = (
            segment,
            observations,
            step,
            version,
        )
        self.deadline_at = deadline_at
        # True from the moment a tool call starts until its outcome row is written.
        self.may_have_run = False
        self.waiting: Waiting | None = None

    @property
    def tenant(self) -> str:
        return self.who.tenant


def _signature(fn: Callable, where: str) -> None:
    if not inspect.iscoroutinefunction(fn):
        raise StartupError(f"{where}: an @agent_route method is `async def`")
    parameters = list(inspect.signature(fn).parameters.values())
    if [p.name for p in parameters] != ["self", "task"] or parameters[
        1
    ].default is not inspect.Parameter.empty:
        raise StartupError(
            f"{where}: an @agent_route method takes exactly (self, task: str)"
        )
    found = hints(fn, where)
    if found.get("task") is not str or found.get("return") is not AgentAnswer:
        raise StartupError(f"{where}: write `task: str` and return `AgentAnswer`")


def agent_route(
    *,
    tools,
    instruct: str,
    allow: str,
    approve=(),
    rules: tuple[Only, ...] | list[Only] = (),
    steps: int = 12,
    tool_calls: int = 8,
    tokens: int = 65536,
    deadline: str | float = "60s",
    fields=(),
    run_ttl: str | float = "24h",
    approval: str | float = "1h",
    path: str | None = None,
):
    """Declare an agent route: `async def (self, task: str) -> AgentAnswer` with an empty body.

    `tools` names local operations (`orders.list`, a unit method) and remote tools (`weather.forecast`).
    `approve` names tools that need a reviewer before each call. `rules` sends calls that fail an `Only`
    rule to the same review. `instruct` is the model's task and is never published. `fields` names non-secret argument fields to keep in the audit log. `run_ttl` bounds
    a paused run; `approval` bounds one approval (60 seconds to 24 hours). `deadline` bounds one segment
    of a run, including the approved call that resumes it (up to five minutes).
    """
    names = tuple(tools)
    if not names or len(names) > 32 or len(set(names)) != len(names):
        raise StartupError("Declare from 1 to 32 distinct tools.")
    if any(type(name) is not str or not _NAME.fullmatch(name) for name in names):
        raise StartupError(
            "Tool names are lowercase, such as orders.list or weather.forecast."
        )
    approved = tuple(approve)
    if not set(approved) <= set(names):
        raise StartupError(
            "Only declared tools can need approval. Check approve= against tools=."
        )
    by_tool = checked_rules(rules, names)
    constraints = tuple(by_tool[name] for name in sorted(by_tool))
    if "memory.remember" in names and "memory.remember" not in approved:
        raise StartupError(
            "memory.remember needs approve=, so a person checks each note before it is stored."
        )
    if (
        type(instruct) is not str
        or not instruct.strip()
        or len(instruct.encode("utf-8")) > 4096
    ):
        raise StartupError(
            "Set instruct= to the model's task, 1 to 4096 bytes of text."
        )
    if type(allow) is not str or not allow:
        raise StartupError(
            "An agent route needs allow=, so a caller must hold a permission."
        )
    if not (1 <= steps <= 64 and 1 <= tool_calls <= 32 and 1 <= tokens <= 1048576):
        raise StartupError(
            "Choose steps 1 to 64, tool calls 1 to 32 and tokens up to 1048576."
        )
    duration = seconds(deadline)
    if not 0 < duration <= 300:
        raise StartupError("Set the agent deadline up to five minutes.")
    pause = seconds(run_ttl)
    if not 0 < pause <= 7 * 86400:
        raise StartupError("Keep a paused run for up to seven days.")
    wait = seconds(approval)
    if not 60 <= wait <= 86400:
        raise StartupError("Set the approval lifetime from 60 seconds to 24 hours.")
    if any(
        type(name) is not str or not re.fullmatch(r"[a-z][a-z0-9_]{0,63}", name)
        for name in fields
    ):
        raise StartupError("Name audit fields as lowercase argument names.")
    keep = tuple(fields)

    def mark(fn):
        where = fn.__qualname__
        _signature(fn, where)
        _empty_body(fn, where)
        route = AgentRoute(
            name=_agent_name(where),
            tools=names,
            approve=approved,
            rules=constraints,
            instruction=instruct,
            allow=allow,
            steps=steps,
            tool_calls=tool_calls,
            tokens=tokens,
            deadline=duration,
            fields=keep,
            run_ttl=int(pause),
            approval=int(wait),
        )

        async def handler(
            self,
            body: Task,
            ai: Inject[AI],
            db: Inject[Db],
            who: Caller,
        ) -> AgentAnswer:
            return await start(route, body.task, who, ai, AgentStore(db))

        handler.__name__, handler.__qualname__, handler.__doc__ = (
            fn.__name__,
            fn.__qualname__,
            fn.__doc__,
        )
        handler.__module__ = fn.__module__
        handler.__annotations__ = {
            "body": Task,
            "ai": Inject[AI],
            "db": Inject[Db],
            "who": Caller,
            "return": AgentAnswer,
        }
        setattr(handler, AGENT_ROUTE, route)
        return _mark(
            handler,
            "POST",
            path,
            False,
            allow=allow,
            extra={"mcp": False, "transactional": False},
        )

    return mark


def _agent_name(where: str) -> str:
    """`Desk.help` becomes `desk_help`. The unit and the method together name the agent."""
    parts = where.split(".")[-2:]
    name = re.sub(r"[^a-z0-9_]", "_", "_".join(parts).lower())[:64]
    if not _AGENT.fullmatch(name):
        raise StartupError(
            f"{where}: name the agent route with lowercase letters and digits."
        )
    return name


def _json(value) -> str:
    return json.dumps(
        value,
        ensure_ascii=False,
        allow_nan=False,
        separators=(",", ":"),
        sort_keys=True,
    )


def _answer(
    status: str, text: str = "", run: str | None = None, waiting=()
) -> AgentAnswer:
    return AgentAnswer(status, text, run, tuple(waiting))


def _waiting(row: ApprovalRow, run: str) -> Waiting:
    return Waiting(
        run=run,
        step=row.step,
        tool=row.tool,
        arguments=row.arguments,
        expires_at=row.expires_at.isoformat(),
    )


def _bounded_tool(name: object) -> str:
    return (
        name[:_MAX_TOOL_NAME] if type(name) is str and name.isprintable() else "invalid"
    )


def _ms(started: float) -> int:
    return min(int((monotonic() - started) * 1000), 86400000)


def _lease(route: AgentRoute) -> int:
    """A running segment keeps its lease for the whole deadline, plus a grace period."""
    return math.ceil(route.deadline) + LEASE_GRACE_SECONDS


def _left(session: _Session) -> float:
    return max(session.deadline_at - monotonic(), 0.001)


async def _shielded(coro):
    """Run a write to the end even when the caller is cancelled while it waits."""
    task = asyncio.ensure_future(coro)
    try:
        return await asyncio.shield(task)
    except asyncio.CancelledError:
        await task
        raise


async def _finish_shielded(session: _Session, state: str) -> None:
    if session.version is None:
        return
    await _shielded(
        session.store.finish(
            session.tenant,
            session.owner,
            session.run_id,
            session.version,
            state=state,
            answer=None,
        )
    )


async def start(
    route: AgentRoute,
    task: str,
    who: Caller,
    ai: AI,
    store: AgentStore,
) -> AgentAnswer:
    """Start a run: plan, act, and stop at a finish, a refusal or an approval pause."""
    if route.local is None:
        raise StartupError("This agent route is not bound to the app.")
    schemas = await route.schemas()
    session = _Session(
        route=route,
        store=store,
        ai=ai,
        who=who,
        run_id=uuid4().hex,
        task=task,
        owner=who.user_id,
        fingerprint=route.fingerprint(schemas),
        schemas=schemas,
        steps=route.steps,
        tool_calls=route.tool_calls,
        tokens=route.tokens,
        segment=1,
        observations=[],
        step=0,
        version=None,
        deadline_at=monotonic() + route.deadline,
    )
    return await _segment(session)


async def _segment(session: _Session) -> AgentAnswer:
    """Run the planner from the stored state until it finishes, is refused, or waits for an approval."""
    route, store = session.route, session.store
    if min(session.steps, session.tool_calls, session.tokens) < 1:
        return await _stop(session, "refused", _LIMIT_TEXT)
    left = session.deadline_at - monotonic()
    if left <= 0:
        return await _stop(session, "refused", _TIME_TEXT)
    planner = model_planner(
        session.ai,
        session.ai.model,
        session.schemas,
        task=session.task,
        instruction=route.instruction,
        key=f"agent-{session.run_id}-{session.segment}",
    )
    turns = 0
    executed = 0

    async def plan(observations):
        nonlocal turns
        turns += 1
        step = await planner(observations)
        if step.tool is not None and step.tool not in route.tools:
            await store.audit(
                session.tenant,
                session.who.user_id,
                agent=route.name,
                tool=_bounded_tool(step.tool),
                outcome="refused",
                run=session.run_id,
            )
        return step

    async def invoke(name: str, arguments: dict):
        nonlocal executed
        executed += 1
        value = await _execute(session, name, arguments, approved=None)
        _keep(session, _observation(name, value))
        return value

    async def review(name: str, arguments: dict) -> bool:
        op = route.local.operation(name)
        if op is not None and op.allow not in session.who.permissions:
            await store.audit(
                session.tenant,
                session.who.user_id,
                agent=route.name,
                tool=name,
                outcome="refused",
                run=session.run_id,
            )
            raise Forbidden("The selected operation is unavailable to this caller.")
        session.step += 1
        digest = digest_of(arguments)
        await store.audit(
            session.tenant,
            session.who.user_id,
            agent=route.name,
            tool=name,
            outcome="proposed",
            run=session.run_id,
            step=session.step,
            digest=digest,
            fields=named_fields(arguments, route.fields),
        )
        await _pause(
            session,
            tool=name,
            arguments=arguments,
            digest=digest,
            turns=turns,
            executed=executed,
        )
        raise _Pause()

    agent = Agent(
        plan,
        name=route.name,
        tools=route.tools,
        approve=route.approve,
        rules=route.rules,
        steps=session.steps,
        tool_calls=session.tool_calls,
        tokens=session.tokens,
        deadline=left,
    )
    try:
        result = await agent.run(
            invoke=invoke, review=review, context=list(session.observations)
        )
    except _Pause:
        return _answer("waiting", "", session.run_id, (session.waiting,))
    except _Unknown:
        await _finish_shielded(session, "unknown")
        return _answer("unknown", _UNKNOWN_TEXT, _stored_id(session))
    except BaseException:
        # A limit, a refusal, a deadline, a provider error or a cancel ends the run at once.
        await _finish_shielded(
            session, "unknown" if session.may_have_run else "refused"
        )
        raise
    if session.version is not None:
        await store.finish(
            session.tenant,
            session.owner,
            session.run_id,
            session.version,
            state="done",
            answer=result.answer,
        )
    return _answer("done", result.answer)


def _stored_id(session: _Session) -> str | None:
    return session.run_id if session.version is not None else None


def _keep(session: _Session, observation: dict) -> None:
    session.observations.append(observation)
    del session.observations[:-_KEEP]


async def _stop(session: _Session, state: str, text: str) -> AgentAnswer:
    if session.version is not None:
        await session.store.finish(
            session.tenant,
            session.owner,
            session.run_id,
            session.version,
            state=state,
            answer=None,
        )
    return _answer(state, text, _stored_id(session))


async def _pause(
    session: _Session,
    *,
    tool: str,
    arguments: dict,
    digest: str,
    turns: int,
    executed: int,
) -> None:
    """Store the paused run and its approval request, then record what waits. Budgets are what is left."""
    active = budget._active.get()
    tokens_left = 0 if active is None else active.remaining_tokens
    pending = _json({"step": session.step, "tool": tool, "digest": digest})
    await session.store.pause(
        session.tenant,
        session.owner,
        session.run_id,
        session.version,
        new=session.version is None,
        task=session.task,
        agent=session.route.name,
        fingerprint=session.fingerprint,
        observations=_json(session.observations),
        pending=pending,
        steps_left=max(session.steps - turns, 0),
        tool_calls_left=max(session.tool_calls - executed - 1, 0),
        tokens_left=max(tokens_left, 0),
        segment=session.segment,
        approval={
            "step": session.step,
            "tool": tool,
            "digest": digest,
            "arguments": _json(arguments),
            "lifetime": session.route.approval,
        },
        expires_seconds=session.route.run_ttl,
    )
    row = await session.store.approval(session.tenant, session.run_id, session.step)
    session.waiting = _waiting(row, session.run_id)


def _message(error: VectorError) -> str:
    text = str(error).strip()
    return text[:_MAX_ERROR] if text else "the tool failed"


async def _execute(
    session: _Session, name: str, arguments: dict, *, approved: ApprovalRow | None
):
    """One tool call: the intent row first (unless an approval already wrote it), the call, then the outcome row.

    If the intent row cannot be written, this raises before the tool runs. A refusal by the engine
    is a `Forbidden` and stops the run. A timeout raises `_Unknown`, and an interrupt is re-raised,
    after the unknown row is written. A tool's own error becomes an observation the planner sees,
    so it can correct its arguments.
    """
    route, store = session.route, session.store
    digest = digest_of(arguments)
    if approved is None:
        session.step += 1
    step = session.step
    fields = named_fields(arguments, route.fields)
    actor = session.who.user_id
    approver = None if approved is None else approved.decided_by
    if approved is None:
        await store.audit(
            session.tenant,
            actor,
            agent=route.name,
            tool=name,
            outcome="proposed",
            run=session.run_id,
            step=step,
            digest=digest,
            fields=fields,
        )
    started = monotonic()
    session.may_have_run = True
    try:
        async with asyncio.timeout(_left(session)):
            if name in route.remote:
                value = await session.route._connections.invoke_for(_no_local)(
                    name, arguments
                )
            else:
                value = await route.local.call(
                    name,
                    arguments,
                    session.who,
                    key=(f"{session.run_id}-{step}", digest),
                )
    except Forbidden:
        session.may_have_run = False
        await store.audit(
            session.tenant,
            actor,
            agent=route.name,
            tool=name,
            outcome="refused",
            run=session.run_id,
            step=step,
            digest=digest,
            fields=fields,
            approver=approver,
            duration_ms=_ms(started),
        )
        raise
    except TimeoutError, DeadlineExceeded:
        # The deadline passed mid-call, here or at the remote service: the call may have run, so its outcome is unknown.
        await _shielded(
            store.audit(
                session.tenant,
                actor,
                agent=route.name,
                tool=name,
                outcome="unknown",
                run=session.run_id,
                step=step,
                digest=digest,
                fields=fields,
                approver=approver,
                duration_ms=_ms(started),
            )
        )
        raise _Unknown() from None
    except VectorError as error:
        await store.audit(
            session.tenant,
            actor,
            agent=route.name,
            tool=name,
            outcome="failed",
            run=session.run_id,
            step=step,
            digest=digest,
            fields=fields,
            approver=approver,
            duration_ms=_ms(started),
        )
        session.may_have_run = False
        return {"error": _message(error)}
    except Exception:  # noqa: BLE001 - any other tool failure is an observation, with no detail shown
        await store.audit(
            session.tenant,
            actor,
            agent=route.name,
            tool=name,
            outcome="failed",
            run=session.run_id,
            step=step,
            digest=digest,
            fields=fields,
            approver=approver,
            duration_ms=_ms(started),
        )
        session.may_have_run = False
        return {"error": "the tool failed"}
    except BaseException:
        await _shielded(
            store.audit(
                session.tenant,
                actor,
                agent=route.name,
                tool=name,
                outcome="unknown",
                run=session.run_id,
                step=step,
                digest=digest,
                fields=fields,
                approver=approver,
                duration_ms=_ms(started),
            )
        )
        raise
    # The call has run: its row is written even when the caller is cancelled now.
    await _shielded(
        store.audit(
            session.tenant,
            actor,
            agent=route.name,
            tool=name,
            outcome="executed",
            run=session.run_id,
            step=step,
            digest=digest,
            fields=fields,
            approver=approver,
            duration_ms=_ms(started),
        )
    )
    session.may_have_run = False
    return value


async def _no_local(name: str, arguments: dict):
    raise Forbidden("The selected operation is unavailable to this caller.")


async def continue_run(
    route: AgentRoute,
    run_id: str,
    who: Caller,
    ai: AI,
    store: AgentStore,
) -> AgentAnswer:
    """Resume a paused run as its original owner, after its approval. Refuses anything that changed."""
    if route.local is None:
        raise StartupError("This agent route is not bound to the app.")
    row = await store.load_run(who.tenant, who.user_id, run_id)
    if row is None or row.agent != route.name:
        raise Conflict("There is no such run for this caller.")
    if row.state in ("done", "refused", "unknown"):
        raise Conflict("This run has already finished.")
    schemas = await route.schemas()
    if route.fingerprint(schemas) != row.fingerprint:
        await store.finish(
            who.tenant, who.user_id, run_id, row.version, state="refused", answer=None
        )
        raise Conflict("The app changed since this run paused. Start a new run.")
    if row.state == "running":
        if not row.lease_expired:
            raise Conflict("This run is busy. Try again shortly.")
        return await _recover(route, run_id, who, store, row.version)
    pending = json.loads(row.pending or "{}")
    approval = await store.approval(who.tenant, run_id, pending.get("step", 0))
    if (
        approval is None
        or approval.tool != pending.get("tool")
        or approval.digest != pending.get("digest")
    ):
        raise Conflict("There is no approval for this run.")
    if approval.expired and approval.decision != "rejected":
        await store.finish(
            who.tenant,
            who.user_id,
            run_id,
            row.version,
            state="refused",
            answer=None,
        )
        raise Conflict("This approval expired. The run has stopped; start a new run.")
    if approval.decision == "pending":
        return _answer("waiting", "", run_id, (_waiting(approval, run_id),))
    if approval.decision == "rejected":
        await store.finish(
            who.tenant,
            who.user_id,
            run_id,
            row.version,
            state="refused",
            answer=None,
        )
        return _answer(
            "refused",
            "A reviewer rejected this tool call, so the run has stopped.",
            run_id,
        )
    arguments = json.loads(approval.arguments)
    if digest_of(arguments) != approval.digest:
        raise Conflict("The stored arguments do not match their approval.")
    session = _Session(
        route=route,
        store=store,
        ai=ai,
        who=who,
        run_id=run_id,
        task=row.task,
        owner=row.owner,
        fingerprint=row.fingerprint,
        schemas=schemas,
        steps=row.steps_left,
        tool_calls=row.tool_calls_left,
        tokens=row.tokens_left,
        segment=row.segment + 1,
        observations=json.loads(row.observations),
        step=approval.step,
        version=None,
        deadline_at=monotonic() + route.deadline,
    )
    claimed = await store.claim(
        who.tenant,
        who.user_id,
        run_id,
        row.version,
        step=approval.step,
        tool=approval.tool,
        digest=approval.digest,
        in_flight=_json(
            {"step": approval.step, "tool": approval.tool, "digest": approval.digest}
        ),
        lease_seconds=_lease(route),
    )
    session.version = claimed.version
    try:
        value = await _execute(session, approval.tool, arguments, approved=approval)
    except _Unknown:
        await _finish_shielded(session, "unknown")
        return _answer("unknown", _UNKNOWN_TEXT, run_id)
    except BaseException:
        await _finish_shielded(
            session, "unknown" if session.may_have_run else "refused"
        )
        raise
    _keep(session, _observation(approval.tool, value))
    session.version = await store.save_segment(
        who.tenant,
        who.user_id,
        run_id,
        session.version,
        observations=_json(session.observations),
        in_flight=None,
        segment=session.segment,
    )
    return await _segment(session)


async def _recover(
    route: AgentRoute, run_id: str, who: Caller, store: AgentStore, version: int
) -> AgentAnswer:
    """A running run whose lease expired. A call may have run, so the run ends unknown and is never planned again."""
    finished = await store.finish(
        who.tenant, who.user_id, run_id, version, state="unknown", answer=None
    )
    if not finished:
        raise Conflict("This run is busy. Try again shortly.")
    for step in await store.open_steps(who.tenant, run_id):
        await store.audit(
            who.tenant,
            who.user_id,
            agent=route.name,
            tool=step.tool,
            outcome="unknown",
            run=run_id,
            step=step.step,
            digest=step.digest,
            fields=step.fields,
        )
    return _answer(
        "unknown",
        "The run stopped before it finished, so a tool call may have run. It was not repeated.",
        run_id,
    )


def _connections_of(graph) -> Connections | None:
    """The app's Connections instance, when one is read at startup. A provider function is not read here."""
    node = graph.find(Connections, "agent routes", "app")
    return node.source if isinstance(node.source, Connections) else None


def bind_agent_routes(graph, compiled) -> list[AgentRoute]:
    """Attach every agent route of the app to its operations and connections. Called once, at startup."""
    marked = [
        (cls, name, getattr(value, AGENT_ROUTE))
        for cls in graph.units
        for name, value in vars(cls).items()
        if hasattr(value, AGENT_ROUTE)
    ]
    units = [cls for cls in graph.units if hasattr(cls, AGENT_UNITS)]
    if not marked:
        return []
    names: dict[str, str] = {}
    for cls, name, route in marked:
        if route.name in names:
            raise StartupError(
                f"Two agent routes are named {route.name} ({names[route.name]} and {cls.__name__}.{name}). "
                "Rename one of their units or methods."
            )
        names[route.name] = f"{cls.__name__}.{name}"
    connections = _connections_of(graph)
    refused_ops = frozenset(f"{cls.__name__}.{name}" for cls, name, _ in marked)
    refused_units = frozenset(cls.__name__ for cls in units)
    found = []
    for cls, name, route in marked:
        route.bind(
            compiled,
            connections,
            f"{cls.__name__}.{name}",
            refused_ops=refused_ops,
            refused_units=refused_units,
        )
        found.append(route)
    return found


__all__ = [
    "AgentAnswer",
    "AgentRoute",
    "Task",
    "Waiting",
    "agent_route",
    "bind_agent_routes",
    "continue_run",
    "start",
]
