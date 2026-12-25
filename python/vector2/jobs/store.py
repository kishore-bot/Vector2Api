"""PostgreSQL persistence for the job queue and schedule cursors."""

import asyncio
import json
import re
from collections.abc import Callable, Collection
from contextlib import nullcontext
from dataclasses import dataclass
from datetime import UTC, datetime
from uuid import uuid4

from vector2.core.errors import Invalid, StartupError
from vector2.core.unit import Caller
from vector2.data.database.conditions import _need_transaction
from vector2.data.db import Db
from vector2.data.migrate.catalog import JOB_PAYLOADS, JOBS, KEYS, SCHEDULES

_JOBS = f"public.{JOBS}"
_SCHEDULES = f"public.{SCHEDULES}"
_PAYLOADS = f"public.{JOB_PAYLOADS}"
_SECOND = "interval '1 second'"
_COLUMNS = "id, name, schema, tenant, user_id, retries, priority, due_at, state, attempt, generation"
_NOW = f"statement_timestamp() + $2::float8 * {_SECOND}"
# The pending index orders each name's queue. Compare at most one unlocked
# head per name with the expired leases, preserving the global claim order.
_CLAIM_CANDIDATES = f"""
    candidate AS (
        SELECT id FROM (
            SELECT pending.* FROM unnest($1::text[]) AS wanted(name)
            CROSS JOIN LATERAL (
                SELECT id, priority, due_at FROM {_JOBS}
                WHERE name = wanted.name AND state = 'pending' AND due_at <= {_NOW}
                ORDER BY priority DESC, due_at, id LIMIT 1 FOR UPDATE SKIP LOCKED
            ) AS pending
            UNION ALL
            SELECT expired.* FROM (
             SELECT id, priority, due_at FROM {_JOBS}
             WHERE name = ANY($1::text[]) AND state = 'running'
               AND attempt <= retries AND lease_until <= {_NOW}
             ORDER BY priority DESC, due_at, id LIMIT 1 FOR UPDATE SKIP LOCKED
            ) AS expired
        ) AS ready ORDER BY priority DESC, due_at, id LIMIT 1
    ),
    crashed AS (
        SELECT id FROM {_JOBS}
        WHERE name = ANY($1::text[]) AND state = 'running'
          AND attempt > retries AND lease_until <= {_NOW}
        ORDER BY lease_until, id LIMIT 32 FOR UPDATE SKIP LOCKED
    )
"""
# Before the payload of a job that an API key started. A payload is JSON, so it never begins like this.
_LIMITED = "!"
_TIDY_BATCH = 100
_RETRY_ASSIGNMENTS = (
    "state = 'pending', attempt = 1, due_at = clock_timestamp(), finished_at = NULL, "
    "mismatch_since = NULL, error_type = NULL, error_code = NULL, error_place = NULL"
)
_TIDY_JOB_SQL = f"""DELETE FROM {_JOBS} AS j USING (
    SELECT id FROM {_JOBS} WHERE state = $1 AND
    finished_at <= statement_timestamp() - $2::float8 * interval '1 day'
    ORDER BY finished_at, id LIMIT {_TIDY_BATCH} FOR UPDATE SKIP LOCKED
) AS old WHERE j.id = old.id"""
_TIDY_KEY_SQL = f"""DELETE FROM public.{KEYS} AS k USING (
    SELECT tenant, route, key FROM public.{KEYS}
    WHERE made <= statement_timestamp() - $1::float8 * interval '1 hour'
    ORDER BY made LIMIT {_TIDY_BATCH} FOR UPDATE SKIP LOCKED
) AS old WHERE (k.tenant, k.route, k.key) = (old.tenant, old.route, old.key)"""


@dataclass(frozen=True, slots=True)
class Claim:
    """The data and fencing generation of one leased job."""

    id: str
    lease: int
    name: str
    schema: str
    payload: str
    tenant: str | None
    user_id: str | None
    attempt: int
    retries: int
    offset: float = 0

    @property
    def arguments(self) -> str:
        """The payload as JSON."""
        return self.payload.removeprefix(_LIMITED)

    @property
    def caller(self) -> Caller | None:
        """Who started the job. The rights of the user's roles do not come back for an API key."""
        if not self.tenant:
            return None
        user_id = self.user_id or ""
        if self.payload.startswith(_LIMITED):
            return Caller._with_roles(self.tenant, user_id, (), (), limited=True)
        return Caller(self.tenant, user_id)


def _bounded_payload(payload: str) -> None:
    if len(payload) <= 65536 and len(payload.encode("utf-8")) <= 65536:
        return
    raise Invalid("job arguments exceed 65536 bytes, pass a reference to stored data")


def _label(value: str, limit: int, fallback: str) -> str:
    return value if value and re.fullmatch(r"[a-zA-Z0-9_.:<>-]+", value[:limit]) and len(value) <= limit else fallback


class JobStore:
    """Persist jobs through the same Db as the calling operation."""

    def __init__(self, db: Db):
        self.db = db

    async def check(self) -> None:
        """Require the queue tables installed through the migration flow."""
        rows, _ = await self.db._run(
            f"SELECT to_regclass('{_JOBS}') IS NOT NULL AND "
            f"to_regclass('{_SCHEDULES}') IS NOT NULL AND "
            f"to_regclass('{_PAYLOADS}') IS NOT NULL AND EXISTS ("
            f"SELECT FROM pg_attribute WHERE attrelid = to_regclass('{_JOBS}') "
            "AND attname = 'mismatch_since' AND NOT attisdropped) AS ready", [], internal=True,
        )
        if not rows[0]["ready"]:
            raise StartupError("job tables are missing or outdated. Run vector db generate, inspect and apply the migration")

    async def enqueue(
        self, name: str, schema: str, payload: str, *, tenant: str | None = None,
        user_id: str | None = None, limited: bool = False, retries: int, priority: int, after: float = 0,
        offset: float = 0,
    ) -> str:
        """Add a pending job, joining the caller's current transaction. `limited`: an API key starts it."""
        payload = _LIMITED + payload if limited else payload
        _bounded_payload(payload)
        job_id = str(uuid4())
        await self.db._run(
            f"WITH job AS (INSERT INTO {_JOBS} ({_COLUMNS}) "
            f"VALUES ($1,$2,$3,$5,$6,$7,$8,clock_timestamp() + $9::float8 * {_SECOND},'pending',1,0) "
            f"RETURNING id) INSERT INTO {_PAYLOADS} (id, payload) SELECT id, $4 FROM job",
            [job_id, name, schema, payload, tenant, user_id, retries, priority, after + offset], internal=True,
        )
        return job_id

    async def enqueue_listeners(
        self, listeners, payload: str, *, tenant, user_id, offset: float, limited: bool = False,
    ) -> None:
        """Insert all listeners with their own job IDs in one queue statement."""
        payload = _LIMITED + payload if limited else payload
        _bounded_payload(payload)
        entries = json.dumps([
            {"id": str(uuid4()), "name": job.name, "schema": job.schema,
             "retries": job.retries, "priority": job.priority}
            for job in listeners
        ])
        await self.db._run(
            f"""WITH added AS (
                INSERT INTO {_JOBS} ({_COLUMNS})
                SELECT id, name, schema, $3, $4, retries, priority,
                    statement_timestamp() + $5::float8 * {_SECOND}, 'pending', 1, 0
                FROM jsonb_to_recordset($1::text::jsonb)
                    AS listener(id text, name text, schema text, retries bigint, priority bigint)
                RETURNING id
            ) INSERT INTO {_PAYLOADS} (id, payload) SELECT id, $2 FROM added""",
            [entries, payload, tenant, user_id, offset], internal=True,
        )

    async def claim(self, names: Collection[str], lease_seconds: float, *, offset: float = 0) -> Claim | None:
        """Claim a due job or recover an expired lease, skipping locked rows."""
        if not names:
            return None
        rows, _ = await self.db._run(
            f"""WITH {_CLAIM_CANDIDATES}, dead_letter AS (
                UPDATE {_JOBS} AS j SET state = 'dead', generation = j.generation + 1,
                    lease_until = NULL, finished_at = clock_timestamp() + $2::float8 * {_SECOND},
                    error_type = 'JobCrashed', error_code = 'E_JOB_CRASHED', error_place = j.name
                FROM crashed WHERE j.id = crashed.id
            )
            UPDATE {_JOBS} AS j SET state = 'running', generation = j.generation + 1,
                attempt = j.attempt + (j.state = 'running')::int,
                lease_until = clock_timestamp() + ($2 + $3::float8) * {_SECOND}
            FROM candidate JOIN {_PAYLOADS} AS p ON p.id = candidate.id
            WHERE j.id = candidate.id
            RETURNING j.id, generation AS lease, name, schema, p.payload, tenant, user_id, attempt, retries""",
            [list(names), offset, lease_seconds], alone=True, internal=True,
        )
        return Claim(**rows[0], offset=offset) if rows else None

    async def _fenced(self, claim: Claim, assignments: str, values: list, offset, *, alone=True) -> bool:
        # Finish checking the generation and acquire the row before checking the
        # clock. This also fences a statement that waited behind a rolled-back lock.
        _, changed = await self.db._run(
            f"""WITH locked AS MATERIALIZED (
                SELECT id, lease_until FROM {_JOBS}
                WHERE id = $1 AND generation = $2 AND state = 'running' FOR UPDATE
            )
            UPDATE {_JOBS} AS j SET {assignments} FROM locked
            WHERE j.id = locked.id AND locked.lease_until > clock_timestamp() + $3::float8 * {_SECOND}""",
            [claim.id, claim.lease, claim.offset if offset is None else offset, *values],
            alone=alone, internal=True,
        )
        return changed == 1

    async def renew(self, claim: Claim, lease_seconds: float, *, offset: float | None = None) -> bool:
        """Extend only an active lease of this generation."""
        return await self._fenced(
            claim, f"lease_until = clock_timestamp() + ($3::float8 + $4::float8) * {_SECOND}",
            [lease_seconds], offset,
        )

    async def done(self, claim: Claim, *, offset: float | None = None) -> bool:
        """Finish in the job's work transaction. The caller rolls back on a lost lease."""
        _need_transaction("marking a job done")
        finished = await self._fenced(
            claim, f"state = 'done', finished_at = clock_timestamp() + $3::float8 * {_SECOND}, "
            "lease_until = NULL, error_type = NULL, error_code = NULL, error_place = NULL",
            [], offset, alone=False,
        )
        if finished:
            await self.db._run(f"DELETE FROM {_PAYLOADS} WHERE id = $1", [claim.id], internal=True)
        return finished

    async def fail(
        self, claim: Claim, *, error: tuple[str, str, str], delay: float | None = None,
        offset: float | None = None, retries: int | None = None,
    ) -> bool:
        """Record only error labels and either reschedule or dead-letter the job."""
        labels = [_label(value, limit, default) for value, limit, default in zip(
            error, (128, 128, 256), ("JobError", "E_JOB", "<job>"), strict=True,
        )]
        budget = claim.retries if retries is None else retries
        assignments = (
            "lease_until = NULL, mismatch_since = NULL, error_type = $4, "
            "error_code = $5, error_place = $6, retries = $7"
        )
        if delay is None or claim.attempt > budget:
            return await self._fenced(
                claim, assignments + f", state = 'dead', finished_at = clock_timestamp() + $3::float8 * {_SECOND}",
                [*labels, budget], offset,
            )
        return await self._fenced(
            claim, assignments + ", state = 'pending', attempt = j.attempt + 1, "
            f"due_at = clock_timestamp() + ($3::float8 + $8::float8) * {_SECOND}",
            [*labels, budget, delay], offset,
        )

    async def release(self, claim: Claim, *, offset: float | None = None) -> bool:
        """Return a live lease to the queue without consuming a retry."""
        return await self._fenced(claim, "state = 'pending', lease_until = NULL", [], offset)

    async def defer_mismatch(self, claim: Claim, *, offset: float | None = None) -> bool:
        """Defer incompatible work for a second and dead-letter it after 15 minutes."""
        now = f"(statement_timestamp() + $3::float8 * {_SECOND})"
        deadline = "j.mismatch_since + interval '15 minutes'"
        return await self._fenced(
            claim,
            f"lease_until = NULL, mismatch_since = coalesce(j.mismatch_since, {now}), "
            f"state = CASE WHEN {deadline} <= {now} THEN 'dead' ELSE 'pending' END, "
            f"finished_at = CASE WHEN {deadline} <= {now} THEN {now} END, "
            f"due_at = least({now} + {_SECOND}, {deadline}), "
            "error_type = 'JobArguments', error_code = 'E_JOB_SCHEMA_MISMATCH', error_place = j.name",
            [], offset,
        )

    async def scheduled(
        self, name: str, schema: str, payload: str, *, retries: int, priority: int, schedule_key: str,
        next_after: Callable[[datetime], datetime], offset: float = 0,
    ) -> bool:
        """Create at most one due run and advance a durable cursor past missed slots."""
        inserted, _ = await self._schedule_poll(
            name, schema, payload, retries=retries, priority=priority, schedule_key=schedule_key,
            next_after=next_after, offset=offset,
        )
        return inserted

    async def _schedule_poll(
        self, name: str, schema: str, payload: str, *, retries: int, priority: int, schedule_key: str,
        next_after: Callable[[datetime], datetime], offset: float,
    ) -> tuple[bool, float | None]:
        """Return whether a run was inserted and the cursor delay on the database clock."""
        _bounded_payload(payload)
        async with self.db.transaction():
            rows, _ = await self.db._run(
                "SELECT pg_try_advisory_xact_lock(hashtextextended($1, 35035)) AS held",
                [schedule_key], internal=True,
            )
            if not rows[0]["held"]:
                return False, None
            rows, _ = await self.db._run(
                f"""SELECT extract(epoch FROM clock_timestamp() + $2::float8 * {_SECOND})::float8 AS now,
                    (SELECT extract(epoch FROM next_at)::float8 FROM {_SCHEDULES} WHERE schedule_key = $1) AS due""",
                [schedule_key, offset], internal=True,
            )
            now, due = rows[0]["now"], rows[0]["due"]
            if due is not None and due > now:
                return False, due - now
            logical_now = datetime.fromtimestamp(now, UTC)
            next_at = next_after(logical_now)
            if next_at.tzinfo is None or next_at.utcoffset() is None or next_at <= logical_now:
                raise ValueError("the next scheduled time must be later than the database clock")
            next_epoch = next_at.timestamp()
            await self.db._run(
                f"INSERT INTO {_SCHEDULES} (schedule_key, next_at) VALUES ($1, to_timestamp($2)) "
                "ON CONFLICT (schedule_key) DO UPDATE SET next_at = excluded.next_at",
                [schedule_key, next_epoch], internal=True,
            )
            if due is None:
                return False, next_epoch - now
            _, changed = await self.db._run(
                f"WITH job AS (INSERT INTO {_JOBS} ({_COLUMNS}, schedule_key, scheduled_for) "
                "VALUES ($1,$2,$3,NULL,NULL,$5,$6,to_timestamp($7),'pending',1,0,$8,to_timestamp($7)) "
                "ON CONFLICT (schedule_key, scheduled_for) DO NOTHING RETURNING id) "
                f"INSERT INTO {_PAYLOADS} (id, payload) SELECT id, $4 FROM job",
                [str(uuid4()), name, schema, payload, retries, priority, due, schedule_key], internal=True,
            )
            return changed == 1, next_epoch - now

    async def list(self, *, dead: bool = False, limit: int = 100) -> list[dict]:
        """Return bounded metadata without payload or caller identifiers."""
        rows, _ = await self.db._run(
            f"SELECT id, name, state, attempt, retries, priority, due_at, finished_at, error_type, error_code, "
            f"error_place FROM {_JOBS} WHERE (state = 'dead') = $1 "
            "ORDER BY due_at DESC, id LIMIT $2",
            [dead, min(max(limit, 1), 1000)], internal=True,
        )
        return rows

    async def unregistered(self, names: Collection[str]):
        """Yield counts of unfinished rows by unrecognized name in bounded pages."""
        after = ""
        known = list(names)
        while True:
            rows, _ = await self.db._run(
                f"SELECT name, count(*) AS count FROM {_JOBS} "
                "WHERE state IN ('pending', 'running') AND name > $2 AND name <> ALL($1::text[]) "
                "GROUP BY name ORDER BY name LIMIT 100",
                [known, after], internal=True,
            )
            for row in rows:
                yield _label(row["name"], 160, "<invalid job name>"), row["count"]
            if len(rows) < 100:
                break
            after = rows[-1]["name"]

    async def retry(self, job_id: str) -> bool:
        """Requeue one dead job with its original ID and a fresh retry budget."""
        _, changed = await self.db._run(
            f"UPDATE {_JOBS} SET {_RETRY_ASSIGNMENTS} WHERE id = $1 AND state = 'dead'",
            [job_id], internal=True,
        )
        return changed == 1

    async def retry_all(self, name: str, *, batch_size: int = 100) -> int:
        """Requeue a named job's existing dead letters in separate bounded updates."""
        if type(batch_size) is not int or not 1 <= batch_size <= 1000:
            raise ValueError("Set batch_size to an integer between 1 and 1000")
        rows, _ = await self.db._run("SELECT clock_timestamp()::text AS cutoff", [], alone=True, internal=True)
        cutoff = rows[0]["cutoff"]
        total = 0
        while True:
            _, changed = await self.db._run(
                f"WITH batch AS (SELECT id FROM {_JOBS} WHERE state = 'dead' AND name = $1 "
                "AND finished_at <= $2::text::timestamptz ORDER BY finished_at, id LIMIT $3 FOR UPDATE) "
                f"UPDATE {_JOBS} AS j SET {_RETRY_ASSIGNMENTS} FROM batch WHERE j.id = batch.id",
                [name, cutoff, batch_size], alone=True, internal=True,
            )
            total += changed
            if changed < batch_size:
                return total

    async def drop(self, job_id: str) -> bool:
        """Delete one job that is not running."""
        _, changed = await self.db._run(
            f"DELETE FROM {_JOBS} WHERE id = $1 AND state <> 'running'", [job_id], internal=True,
        )
        return changed == 1

    async def tidy(
        self, *, finished_days: float, dead_days: float, key_hours: float, control: asyncio.Lock | None = None,
    ) -> int:
        """Sweep expired rows in short, independent transactions for up to one second."""
        pending = [(_TIDY_JOB_SQL, ["done", finished_days]), (_TIDY_JOB_SQL, ["dead", dead_days]),
                   (_TIDY_KEY_SQL, [key_hours])]
        total = 0
        slot = control if control is not None else nullcontext()
        budget = asyncio.timeout(1)
        try:
            async with budget:
                while pending:
                    full = []
                    for sql, values in pending:
                        async with slot:
                            _, changed = await self.db._run(sql, values, alone=True, internal=True)
                        total += changed
                        if changed == _TIDY_BATCH:
                            full.append((sql, values))
                    pending = full
        except TimeoutError:
            if not budget.expired():
                raise
        return total
