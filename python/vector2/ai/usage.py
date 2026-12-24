"""Usage and cost report for model calls, from the PostgreSQL ledger.

`usage_report` groups one tenant's calls by day, user, feature, provider and model. Each row has
call and failure counts, refusals by quota, tokens by kind, cost, and the average and 95th
percentile duration. Costs are estimates: the ledger multiplies the tokens the provider reported
by the prices in your `[ai]` settings. They are not an invoice.

`AiUsage` is a ready unit. Add it to your app and check the permission it names:

    app = App(AiUsage, ...)

Its route is `GET /ai-usage/report`, and it needs the permission `ai-usage:read`. The window is at most 366 days
and the report has at most 1000 rows; `truncated` says when rows were left out.
Durations count finished calls only (succeeded, failed and cancelled). Calls that were not settled
in time are counted as failures and have no duration.
"""

from dataclasses import dataclass
from datetime import UTC, date, datetime, timedelta

from vector2.core.errors import Invalid
from vector2.core.unit import Caller, Inject, query, unit
from vector2.data.db import Db

MAX_DAYS = 366
MAX_ROWS = 1000

_CALLS = """
SELECT (admitted_at AT TIME ZONE 'UTC')::date AS day, subject, feature, provider, model,
       count(*) AS calls,
       count(*) FILTER (WHERE status IN ('failed', 'uncertain')) AS failures,
       coalesce(sum(input_tokens), 0) AS input_tokens,
       coalesce(sum(output_tokens), 0) AS output_tokens,
       coalesce(sum(cached_tokens), 0) AS cached_tokens,
       coalesce(sum(written_tokens), 0) AS written_tokens,
       coalesce(sum(cost), 0) AS cost,
       avg(extract(epoch FROM accounted_at - admitted_at)) FILTER (
           WHERE status IN ('succeeded', 'failed', 'cancelled')) AS average_seconds,
       percentile_cont(0.95) WITHIN GROUP (ORDER BY extract(epoch FROM accounted_at - admitted_at)) FILTER (
           WHERE status IN ('succeeded', 'failed', 'cancelled')) AS p95_seconds
FROM vector2_ai.calls
WHERE tenant = $1 AND admitted_at >= $2 AND admitted_at < $3
GROUP BY 1, 2, 3, 4, 5
ORDER BY 1 DESC, 2, 3, 4, 5
LIMIT $4
"""

_REFUSED = """
SELECT day, subject, feature, provider, model, sum(refused) AS refused
FROM vector2_ai.refusals
WHERE tenant = $1 AND day >= $2 AND day <= $3
GROUP BY 1, 2, 3, 4, 5
ORDER BY 1 DESC, 2, 3, 4, 5
LIMIT $4
"""


@dataclass(frozen=True, slots=True)
class UsageRow:
    """One group of calls. Cost and tokens are estimates; durations are in seconds."""

    tenant: str
    day: date
    user: str
    feature: str
    provider: str
    model: str
    calls: int
    failures: int
    refused: int
    input: int
    output: int
    cached: int
    written: int
    cost: int
    average: float | None
    p95: float | None


@dataclass(frozen=True, slots=True)
class UsageReport:
    """The rows for one tenant and window. `cost` is in micro-units, as in the `[ai]` prices."""

    tenant: str
    start: date
    end: date
    rows: tuple[UsageRow, ...]
    truncated: bool
    estimated: bool = True


async def usage_report(db: Db, *, tenant: str, start: date, end: date, limit: int = MAX_ROWS) -> UsageReport:
    """Report one tenant's calls from `start` to `end`, both UTC days and both included."""
    if type(tenant) is not str or not tenant or "\0" in tenant:
        raise Invalid("Give the tenant of the report.")
    if type(start) is not date or type(end) is not date or start > end or (end - start).days >= MAX_DAYS:
        raise Invalid("Give a report window of at most 366 days, from start to end.")
    if type(limit) is not int or not 1 <= limit <= MAX_ROWS:
        raise Invalid("Set the report row limit from 1 to 1000.")
    from_time = datetime(start.year, start.month, start.day, tzinfo=UTC)
    to_time = datetime.combine(end + timedelta(days=1), datetime.min.time(), tzinfo=UTC)
    async with db.transaction():
        await db._run("SELECT pg_catalog.set_config('vector2_ai.tenant', $1, true)", [tenant])
        calls, _ = await db._run(_CALLS, [tenant, from_time, to_time, limit + 1])
        refused, _ = await db._run(_REFUSED, [tenant, start, end, limit + 1])
    merged: dict[tuple, dict] = {}
    for row in calls:
        key = (row["day"], row["subject"], row["feature"], row["provider"], row["model"])
        merged[key] = {
            "calls": int(row["calls"]), "failures": int(row["failures"]), "refused": 0,
            "input": int(row["input_tokens"]), "output": int(row["output_tokens"]),
            "cached": int(row["cached_tokens"]), "written": int(row["written_tokens"]),
            "cost": int(row["cost"]),
            "average": None if row["average_seconds"] is None else float(row["average_seconds"]),
            "p95": None if row["p95_seconds"] is None else float(row["p95_seconds"]),
        }
    for row in refused:
        key = (row["day"], row["subject"], row["feature"], row["provider"], row["model"])
        found = merged.get(key) or merged.setdefault(key, {
            "calls": 0, "failures": 0, "refused": 0, "input": 0, "output": 0, "cached": 0,
            "written": 0, "cost": 0, "average": None, "p95": None,
        })
        found["refused"] = int(row["refused"])
    keys = sorted(merged, key=lambda k: (-k[0].toordinal(), k[1], k[2], k[3], k[4]))
    truncated = len(keys) > limit or len(calls) > limit or len(refused) > limit
    rows = tuple(
        UsageRow(tenant, day, user, feature, provider, model, **merged[(day, user, feature, provider, model)])
        for day, user, feature, provider, model in keys[:limit]
    )
    return UsageReport(tenant, start, end, rows, truncated)


@unit
class AiUsage:
    """The usage report for the caller's own tenant. Add it to an app with `App(AiUsage, ...)`."""

    @query(allow="ai-usage:read")
    async def report(self, caller: Caller, db: Inject[Db], start: date, end: date) -> UsageReport:
        return await usage_report(db, tenant=caller.tenant, start=start, end=end)
