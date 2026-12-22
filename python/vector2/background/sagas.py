"""Sagas: ordered steps, each with an undo step, and state kept in PostgreSQL.

    checkout = Saga("checkout", [
        Step("reserve", reserve_stock, undo=release_stock),
        Step("charge", charge_card, undo=refund_card, timeout=20),
        Step("ship", create_shipment),
    ])
    run_id = await checkout.start(db, tenant, {"order": 7})
    state = await checkout.resume(db, tenant, run_id)

A failed step starts compensation: the finished steps that have an undo run
their undo in reverse order. A crash leaves the run in the database. The next
`resume` takes the run's lease, skips the steps recorded as done, and carries
on. A step can run again if the process dies after its effect but before its
record, so every step must be idempotent. Use `StepContext.key` as the
idempotency key in the outside system.
"""

import asyncio
import json
from collections.abc import Awaitable, Callable, Mapping, Sequence
from dataclasses import dataclass, field
from typing import Any
from uuid import uuid4

from vector2.background.locks import LeaseLost, LeaseStore
from vector2.background.schema import FLOW_RUNS, FLOW_STEPS
from vector2.core.errors import Invalid, NotFound

MAX_STEPS = 64
MAX_JSON = 65536
FINISHED = frozenset({"done", "failed", "compensated"})


@dataclass(frozen=True, slots=True)
class StepContext:
    """What a step can see: the run, its input and the outputs of earlier steps."""

    run_id: str
    tenant: str
    key: str
    input: Mapping[str, Any]
    outputs: Mapping[str, Any] = field(default_factory=dict)


@dataclass(frozen=True, slots=True)
class Step:
    """One step. `do` returns a JSON-serializable output that `undo` receives."""

    name: str
    do: Callable[[StepContext], Awaitable[Any]]
    undo: Callable[[StepContext, Any], Awaitable[None]] | None = None
    timeout: float = 30.0

    def __post_init__(self):
        if type(self.name) is not str or not 1 <= len(self.name) <= 128:
            raise Invalid("a step name must be text of 1 to 128 characters")
        if not 0 < self.timeout <= 3500:
            raise Invalid(f"step {self.name} timeout must be more than 0 and up to 3500 seconds")


def _encode(value: Any) -> str:
    try:
        text = json.dumps(value, sort_keys=True, separators=(",", ":"))
    except (TypeError, ValueError) as error:
        raise Invalid("a step output must be JSON-serializable") from error
    if len(text.encode("utf-8")) > MAX_JSON:
        raise Invalid("a step output is larger than 65536 bytes")
    return text


def _hold(seconds: float, timeout: float) -> float:
    """Lease length for one step: long enough to cover the step's own time limit."""
    return min(3600.0, max(seconds, timeout + 5.0))


def _label(error: BaseException) -> str:
    # Only the type name is stored. Messages can contain secrets.
    return type(error).__name__


class Saga:
    """An ordered list of steps with undo. Build once and reuse for every run."""

    def __init__(self, name: str, steps: Sequence[Step]):
        if type(name) is not str or not 1 <= len(name) <= 128:
            raise Invalid("a saga name must be text of 1 to 128 characters")
        steps = tuple(steps)
        if not 1 <= len(steps) <= MAX_STEPS:
            raise Invalid(f"a saga needs 1 to {MAX_STEPS} steps")
        names = [step.name for step in steps]
        if len(set(names)) != len(names):
            raise Invalid("step names must be unique inside a saga")
        self.name = name
        self.steps = steps

    async def start(self, db, tenant: str, input: Mapping[str, Any]) -> str:
        """Record a new run in state `running`. Nothing runs until `resume`."""
        payload = _encode(dict(input))
        run_id = str(uuid4())
        await db._run(
            f"INSERT INTO {FLOW_RUNS} (id, tenant, saga, state, input) VALUES ($1, $2, $3, 'running', $4)",
            [run_id, tenant, self.name, payload], internal=True,
        )
        return run_id

    async def resume(self, db, tenant: str, run_id: str, *, holder: str | None = None,
                     seconds: float = 30.0) -> str:
        """Run or finish a run. Returns its state, or `busy` if another worker holds it."""
        leases = LeaseStore(db)
        lease = await leases.acquire(tenant, f"flow:{run_id}", holder=holder, seconds=seconds)
        if lease is None:
            return "busy"
        try:
            return await self._drive(db, leases, lease, seconds)
        finally:
            await leases.release(lease)

    async def status(self, db, tenant: str, run_id: str) -> dict:
        """The run's state, error and recorded steps."""
        run = await _load(db, tenant, run_id)
        steps = await _recorded(db, run_id)
        return {
            "id": run_id,
            "state": run["state"],
            "error": run["error"],
            "steps": [{"name": row["step"], "state": row["state"]} for row in steps.values()],
        }

    async def _drive(self, db, leases: LeaseStore, lease, seconds: float) -> str:
        run = await _load(db, lease.tenant, lease.name.removeprefix("flow:"))
        if run["saga"] != self.name:
            raise Invalid(f"run {run['id']} belongs to saga {run['saga']}, not {self.name}")
        if run["state"] in FINISHED:
            return run["state"]
        run_input = json.loads(run["input"])
        recorded = await _recorded(db, run["id"])
        outputs: dict[str, Any] = {}
        failure = None
        if run["state"] == "running":
            for position, step in enumerate(self.steps):
                row = recorded.get(position)
                if row is not None and row["step"] != step.name:
                    raise Invalid(f"run {run['id']} does not match the saga definition at step {position}")
                if row is not None and row["state"] == "done":
                    outputs[step.name] = json.loads(row["output"]) if row["output"] else None
                    continue
                if not await leases.renew(lease, seconds=_hold(seconds, step.timeout)):
                    raise LeaseLost("the run lease was lost, another worker can take over")
                context = StepContext(run["id"], lease.tenant, f"{run['id']}/{step.name}",
                                      run_input, dict(outputs))
                try:
                    async with asyncio.timeout(step.timeout):
                        text = _encode(await step.do(context))
                except Exception as error:
                    failure = f"step {step.name} failed: {_label(error)}"
                    await _record(db, run["id"], position, step.name, "failed", None, _label(error))
                    break
                await _record(db, run["id"], position, step.name, "done", text, None)
                outputs[step.name] = json.loads(text)
            else:
                await _set_state(db, run["id"], "done")
                return "done"
            await _set_state(db, run["id"], "compensating", failure)
        return await self._compensate(db, lease, run, run_input, seconds)

    async def _compensate(self, db, lease, run, run_input, seconds: float) -> str:
        recorded = await _recorded(db, run["id"])
        leases = LeaseStore(db)
        for position in reversed(range(len(self.steps))):
            step = self.steps[position]
            row = recorded.get(position)
            if step.undo is None or row is None or row["state"] != "done":
                continue
            if not await leases.renew(lease, seconds=_hold(seconds, step.timeout)):
                raise LeaseLost("the run lease was lost, another worker can take over")
            output = json.loads(row["output"]) if row["output"] else None
            context = StepContext(run["id"], lease.tenant, f"{run['id']}/{step.name}:undo", run_input)
            try:
                async with asyncio.timeout(step.timeout):
                    await step.undo(context, output)
            except Exception as error:
                message = f"undo of step {step.name} failed: {_label(error)}"
                await _record(db, run["id"], position, step.name, "failed", row["output"], _label(error))
                await _set_state(db, run["id"], "failed", message)
                return "failed"
            await _record(db, run["id"], position, step.name, "undone", row["output"], None)
        await _set_state(db, run["id"], "compensated")
        return "compensated"


async def _load(db, tenant: str, run_id: str) -> dict:
    rows, _ = await db._run(
        f"SELECT id, saga, state, input, error FROM {FLOW_RUNS} WHERE id = $1 AND tenant = $2",
        [run_id, tenant], internal=True,
    )
    if not rows:
        raise NotFound(f"no run {run_id} in this tenant")
    return rows[0]


async def _recorded(db, run_id: str) -> dict[int, dict]:
    rows, _ = await db._run(
        f"SELECT position, step, state, output FROM {FLOW_STEPS} WHERE run_id = $1 ORDER BY position",
        [run_id], internal=True,
    )
    return {row["position"]: row for row in rows}


async def _record(db, run_id: str, position: int, step: str, state: str, output: str | None,
                  error: str | None) -> None:
    await db._run(
        f"INSERT INTO {FLOW_STEPS} (run_id, position, step, state, output, error) "
        "VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (run_id, position) DO UPDATE SET "
        "state = excluded.state, output = excluded.output, error = excluded.error, updated = clock_timestamp()",
        [run_id, position, step, state, output, error], internal=True,
    )


async def _set_state(db, run_id: str, state: str, error: str | None = None) -> None:
    await db._run(
        f"UPDATE {FLOW_RUNS} SET state = $2, error = coalesce($3, error), updated = clock_timestamp() WHERE id = $1",
        [run_id, state, error[:512] if error else None], internal=True,
    )
