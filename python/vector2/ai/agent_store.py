"""PostgreSQL state of agent runs, approvals and the tool audit log.

Every query sets the tenant (and, for runs, the owner) for its own transaction, and row-level security
filters the rows as well (`agent_schema.sql`). Expiry is judged by the database clock, not the app's.
Audit rows are written with `alone=True`: they commit on their own connection, so an intent row
survives even when the caller rolls back its transaction. An audit write that fails raises, and the
tool is not run.
"""

import dataclasses
import json
from datetime import datetime
from hashlib import sha256
from importlib.resources import files

from vector2.core.errors import Conflict, Invalid
from vector2.data.db import Db

OUTCOMES = frozenset(
    {"proposed", "refused", "approved", "rejected", "executed", "failed", "unknown"}
)
MAX_ARGUMENT_BYTES = 65536
MAX_FIELD_BYTES = 1024
LEASE_GRACE_SECONDS = (
    30  # added to the route's deadline, so a healthy segment never loses its lease
)
_SETTLED = frozenset({"executed", "failed", "refused", "rejected", "unknown"})


def schema_sql() -> str:
    return files("vector2.ai").joinpath("agent_schema.sql").read_text(encoding="utf-8")


def digest_of(arguments: dict) -> str:
    """The digest that binds an approval to one exact set of arguments."""
    text = json.dumps(
        arguments,
        sort_keys=True,
        ensure_ascii=False,
        allow_nan=False,
        separators=(",", ":"),
    )
    if len(text.encode("utf-8")) > MAX_ARGUMENT_BYTES:
        raise Invalid("Keep tool arguments within 64 KiB.")
    return sha256(text.encode("utf-8")).hexdigest()


def named_fields(arguments: dict, names: tuple[str, ...]) -> str | None:
    """The developer's chosen non-secret argument fields, as JSON. Only scalars, at most 1 KiB."""
    if not names:
        return None
    picked = {}
    for name in names:
        value = arguments.get(name)
        if type(value) in (str, int, float, bool, type(None)):
            picked[name] = value
    text = json.dumps(picked, sort_keys=True, ensure_ascii=False, allow_nan=False)
    return text if len(text.encode("utf-8")) <= MAX_FIELD_BYTES else None


@dataclasses.dataclass(frozen=True, slots=True)
class AuditRow:
    """One line of the tool audit log, without arguments, results or prompts."""

    at: datetime
    actor: str
    run: str | None
    step: int | None
    agent: str
    tool: str
    digest: str | None
    fields: str | None
    outcome: str
    duration_ms: int | None
    approver: str | None


@dataclasses.dataclass(slots=True)
class RunRow:
    """A paused or running agent run, as stored. `observations` and `pending` are JSON text."""

    id: str
    owner: str
    agent: str
    fingerprint: str
    state: str
    task: str
    observations: str
    pending: str | None
    in_flight: str | None
    answer: str | None
    segment: int
    steps_left: int
    tool_calls_left: int
    tokens_left: int
    version: int
    expires_at: datetime
    lease_until: datetime | None
    lease_expired: bool


@dataclasses.dataclass(frozen=True, slots=True)
class ApprovalRow:
    run: str
    step: int
    tool: str
    digest: str
    requested_by: str
    arguments: str
    decision: str
    decided_by: str | None
    expires_at: datetime
    used: bool
    expired: bool


class AgentStore:
    """The SQL of runs, approvals and audit rows. One instance per app."""

    def __init__(self, db: Db):
        self._db = db

    async def _scope(self, tenant: str, owner: str | None) -> None:
        await self._db._run(
            "SELECT pg_catalog.set_config('vector2_agent.tenant', $1, true) AS tenant_scope, "
            "pg_catalog.set_config('vector2_agent.owner', $2, true) AS owner_scope",
            [tenant, owner or ""],
        )

    # Audit: each write commits on its own connection, before the tool call (intent) or after it (outcome).

    async def audit(
        self,
        tenant: str,
        actor: str,
        *,
        agent: str,
        tool: str,
        outcome: str,
        run: str | None = None,
        step: int | None = None,
        digest: str | None = None,
        fields: str | None = None,
        duration_ms: int | None = None,
        approver: str | None = None,
    ) -> None:
        if outcome not in OUTCOMES:
            raise Invalid("Unknown audit outcome.")
        await self._db._run(
            "SELECT vector2_agent.audit_write($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
            [
                tenant,
                actor,
                run,
                step,
                agent,
                tool,
                digest,
                fields,
                outcome,
                duration_ms,
                approver,
            ],
            alone=True,
            internal=True,
        )

    async def open_steps(self, tenant: str, run: str) -> list[AuditRow]:
        """The proposed or approved calls of one run that have no outcome row. Each may have run."""
        rows = await self.audit_rows(tenant, run=run, limit=500)
        settled = {row.step for row in rows if row.outcome in _SETTLED}
        opened = {}
        for row in reversed(rows):  # oldest first
            if (
                row.step is not None
                and row.step not in settled
                and row.outcome in ("proposed", "approved")
            ):
                opened.setdefault(row.step, row)
        return list(opened.values())

    async def audit_rows(
        self,
        tenant: str,
        *,
        agent: str | None = None,
        run: str | None = None,
        limit: int = 100,
    ) -> list[AuditRow]:
        if type(limit) is not int or not 1 <= limit <= 500:
            raise Invalid("Read from 1 to 500 audit rows at a time.")
        async with self._db.transaction():
            await self._scope(tenant, None)
            rows, _ = await self._db._run(
                "SELECT at, actor, run, step, agent, tool, digest, fields, outcome, duration_ms, approver "
                "FROM vector2_agent.audit WHERE tenant = $1 AND ($2::text IS NULL OR agent = $2) "
                "AND ($3::text IS NULL OR run = $3) ORDER BY seq DESC LIMIT $4",
                [tenant, agent, run, limit],
            )
        return [
            AuditRow(**{k: row[k] for k in AuditRow.__dataclass_fields__})
            for row in rows
        ]

    # Runs

    async def load_run(self, tenant: str, owner: str, run_id: str) -> RunRow | None:
        async with self._db.transaction():
            await self._scope(tenant, owner)
            rows, _ = await self._db._run(
                "SELECT id, owner, agent, fingerprint, state, task, observations, pending, in_flight, answer, "
                "segment, steps_left, tool_calls_left, tokens_left, version, expires_at, lease_until, "
                "(lease_until < now()) AS lease_expired "
                "FROM vector2_agent.runs WHERE tenant = $1 AND id = $2 AND owner = $3",
                [tenant, run_id, owner],
            )
        return RunRow(**rows[0]) if rows else None

    async def claim(
        self,
        tenant: str,
        owner: str,
        run_id: str,
        version: int,
        *,
        step: int,
        tool: str,
        digest: str,
        in_flight: str,
        lease_seconds: int,
    ) -> RunRow:
        """Use one approval and take the run for one segment, in one transaction.

        The compare-and-set on `version` lets exactly one of two parallel continues win. The approval
        is used in the same transaction, so it works once. A waiting run is taken once; a run that is
        running is never taken here, because its lease expired and it becomes `unknown` instead.
        """
        async with self._db.transaction():
            await self._scope(tenant, owner)
            used, _ = await self._db._run(
                "UPDATE vector2_agent.approvals SET used = true "
                "WHERE tenant = $1 AND run = $2 AND step = $3 AND tool = $4 AND digest = $5 "
                "AND decision = 'approved' AND NOT used AND expires_at > now() RETURNING step",
                [tenant, run_id, step, tool, digest],
            )
            if not used:
                raise Conflict(
                    "This approval is missing, used, rejected or expired. Ask for a new approval."
                )
            rows, _ = await self._db._run(
                "UPDATE vector2_agent.runs SET state = 'running', version = version + 1, "
                "lease_until = now() + make_interval(secs => $4), in_flight = $5 "
                "WHERE tenant = $1 AND id = $2 AND version = $3 AND owner = $6 AND expires_at > now() "
                "AND state = 'waiting' "
                "RETURNING id, owner, agent, fingerprint, state, task, observations, pending, in_flight, answer, "
                "segment, steps_left, tool_calls_left, tokens_left, version, expires_at, lease_until, "
                "(lease_until < now()) AS lease_expired",
                [tenant, run_id, version, lease_seconds, in_flight, owner],
            )
        if not rows:
            raise Conflict(
                "This run is busy, already continued, or expired. Read it again."
            )
        return RunRow(**rows[0])

    async def save_segment(
        self,
        tenant: str,
        owner: str,
        run_id: str,
        version: int,
        *,
        observations: str,
        in_flight: str | None,
        segment: int,
    ) -> int:
        async with self._db.transaction():
            await self._scope(tenant, owner)
            rows, _ = await self._db._run(
                "UPDATE vector2_agent.runs SET observations = $4, in_flight = $5, segment = $6, "
                "version = version + 1 WHERE tenant = $1 AND id = $2 AND version = $3 AND owner = $7 RETURNING version",
                [tenant, run_id, version, observations, in_flight, segment, owner],
            )
        if not rows:
            raise Conflict("The run changed while it ran. Read it again.")
        return int(rows[0]["version"])

    async def pause(
        self,
        tenant: str,
        owner: str,
        run_id: str,
        version: int | None,
        *,
        new: bool,
        task: str,
        agent: str,
        fingerprint: str,
        observations: str,
        pending: str,
        steps_left: int,
        tool_calls_left: int,
        tokens_left: int,
        segment: int,
        approval: dict,
        expires_seconds: int,
    ) -> None:
        """Store a paused run and its approval request in one transaction. A new run is inserted."""
        async with self._db.transaction():
            await self._scope(tenant, owner)
            if new:
                await self._db._run(
                    "INSERT INTO vector2_agent.runs (tenant, owner, id, agent, fingerprint, state, task, "
                    "observations, pending, in_flight, segment, steps_left, tool_calls_left, tokens_left, expires_at) "
                    "VALUES ($1, $2, $3, $4, $5, 'waiting', $6, $7, $8, NULL, $9, $10, $11, $12, "
                    "now() + make_interval(secs => $13))",
                    [
                        tenant,
                        owner,
                        run_id,
                        agent,
                        fingerprint,
                        task,
                        observations,
                        pending,
                        segment,
                        steps_left,
                        tool_calls_left,
                        tokens_left,
                        expires_seconds,
                    ],
                )
            else:
                rows, _ = await self._db._run(
                    "UPDATE vector2_agent.runs SET state = 'waiting', observations = $4, pending = $5, "
                    "in_flight = NULL, steps_left = $6, tool_calls_left = $7, tokens_left = $8, segment = $9, "
                    "version = version + 1, lease_until = NULL, expires_at = now() + make_interval(secs => $10) "
                    "WHERE tenant = $1 AND id = $2 AND version = $3 AND owner = $11 RETURNING id",
                    [
                        tenant,
                        run_id,
                        version,
                        observations,
                        pending,
                        steps_left,
                        tool_calls_left,
                        tokens_left,
                        segment,
                        expires_seconds,
                        owner,
                    ],
                )
                if not rows:
                    raise Conflict("The run changed while it ran. Read it again.")
            await self._db._run(
                "INSERT INTO vector2_agent.approvals (tenant, run, step, agent, tool, digest, requested_by, "
                "arguments, expires_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now() + make_interval(secs => $9))",
                [
                    tenant,
                    run_id,
                    approval["step"],
                    agent,
                    approval["tool"],
                    approval["digest"],
                    owner,
                    approval["arguments"],
                    approval["lifetime"],
                ],
            )

    async def finish(
        self,
        tenant: str,
        owner: str,
        run_id: str,
        version: int,
        *,
        state: str,
        answer: str | None,
    ) -> bool:
        """Set the final state. False when another writer changed the run first."""
        async with self._db.transaction():
            await self._scope(tenant, owner)
            rows, _ = await self._db._run(
                "UPDATE vector2_agent.runs SET state = $4, answer = $5, in_flight = NULL, pending = NULL, "
                "lease_until = NULL, version = version + 1 WHERE tenant = $1 AND id = $2 AND version = $3 "
                "AND owner = $6 RETURNING id",
                [tenant, run_id, version, state, answer, owner],
            )
        return bool(rows)

    async def purge_runs(
        self, tenant: str, owner: str, *, before: datetime, limit: int = 100
    ) -> int:
        """Delete this owner's finished or expired runs created before `before`, at most `limit`. Approvals go with them."""
        if type(limit) is not int or not 1 <= limit <= 1000:
            raise Invalid("Delete from 1 to 1000 runs at a time.")
        async with self._db.transaction():
            await self._scope(tenant, owner)
            rows, _ = await self._db._run(
                "WITH old AS (SELECT id FROM vector2_agent.runs WHERE tenant = $1 AND owner = $2 "
                "AND created_at < $3 AND (state IN ('done', 'refused', 'unknown') OR expires_at < now()) "
                "ORDER BY created_at LIMIT $4) "
                "DELETE FROM vector2_agent.runs r USING old WHERE r.tenant = $1 AND r.id = old.id RETURNING r.id",
                [tenant, owner, before, limit],
            )
        return len(rows)

    # Approvals: the approver's view is tenant-wide, so the approver never needs the run itself.

    async def decide(
        self,
        tenant: str,
        approver: str,
        agent: str,
        run_id: str,
        step: int,
        *,
        decision: str,
        allow_self: bool,
    ) -> ApprovalRow:
        """Decide one pending approval of `agent`. An approver of another agent's run gets a Conflict."""
        if decision not in ("approved", "rejected"):
            raise Invalid("A decision is approved or rejected.")
        async with self._db.transaction():
            await self._scope(tenant, None)
            rows, _ = await self._db._run(
                "UPDATE vector2_agent.approvals SET decision = $6, decided_by = $4, decided_at = now() "
                "WHERE tenant = $1 AND agent = $5 AND run = $2 AND step = $3 AND decision = 'pending' "
                "AND expires_at > now() AND ($7 OR requested_by <> $4) "
                "RETURNING run, step, tool, digest, requested_by, arguments, decision, decided_by, expires_at, used, (expires_at <= now()) AS expired",
                [tenant, run_id, step, approver, agent, decision, allow_self],
            )
        if not rows:
            raise Conflict(
                "This request is decided, expired, or you may not decide your own run."
            )
        return ApprovalRow(**rows[0])

    async def waiting(
        self, tenant: str, agent: str, *, limit: int = 50
    ) -> list[ApprovalRow]:
        async with self._db.transaction():
            await self._scope(tenant, None)
            rows, _ = await self._db._run(
                "SELECT run, step, tool, digest, requested_by, arguments, decision, decided_by, expires_at, used, (expires_at <= now()) AS expired "
                "FROM vector2_agent.approvals WHERE tenant = $1 AND agent = $2 AND decision = 'pending' "
                "AND expires_at > now() ORDER BY expires_at LIMIT $3",
                [tenant, agent, limit],
            )
        return [ApprovalRow(**row) for row in rows]

    async def approval(self, tenant: str, run_id: str, step: int) -> ApprovalRow | None:
        async with self._db.transaction():
            await self._scope(tenant, None)
            rows, _ = await self._db._run(
                "SELECT run, step, tool, digest, requested_by, arguments, decision, decided_by, expires_at, used, (expires_at <= now()) AS expired "
                "FROM vector2_agent.approvals WHERE tenant = $1 AND run = $2 AND step = $3",
                [tenant, run_id, step],
            )
        return ApprovalRow(**rows[0]) if rows else None
