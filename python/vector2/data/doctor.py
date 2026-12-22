"""Read-only PostgreSQL health checks for the configured app and flavor."""

import asyncio

from vector2.core.errors import CliError
from vector2.data.db import open_db
from vector2.data.migrate import _versions, history
from vector2.data.migrate.catalog import KEYS, catalog, discover
from vector2.data.model import meta_of


# pg_stat_activity is cluster-wide. Restrict transaction checks to sessions
# this role can inspect, and never fetch the statement or session identifiers.
_HEALTH = """
WITH sessions AS (
    SELECT state, xact_start, wait_event_type
    FROM pg_stat_activity
    WHERE datname=current_database() AND usename=current_user
      AND backend_type='client backend' AND pid <> pg_backend_pid()
), observed AS (
    SELECT *, xact_start < clock_timestamp() - $1::float8 * interval '1 second' AS overdue
    FROM sessions
)
SELECT pg_is_in_recovery() AS standby,
       current_setting('max_connections')::bigint AS capacity,
       count(*) AS connections,
       count(*) FILTER (WHERE wait_event_type='Lock') AS blocked,
       count(*) FILTER (WHERE overdue) AS long_running,
       count(*) FILTER (WHERE overdue AND state LIKE 'idle in transaction%') AS abandoned
FROM observed
"""


async def _doctor(db, settings, folder):
    rows, _ = await db._run(_HEALTH, [settings.long_transaction])
    stats = rows[0]
    if stats["standby"]:
        raise CliError("configured primary is in recovery. Set database.host to the writable primary")
    lines = [
        "Primary reachable",
        f"Other sessions for this database and role: {stats['connections']}",
        f"Pool capacity per worker per server: {settings.pool}. Server maximum: {stats['capacity']}",
    ]
    roles, _ = await db._run(
        "SELECT rolsuper, rolcreaterole, rolcreatedb FROM pg_catalog.pg_roles WHERE rolname = current_user",
        [],
    )
    if not roles:
        lines.append("WARNING could not verify privileges of the database role")
    else:
        for flag, privilege in (("rolsuper", "SUPERUSER"), ("rolcreaterole", "CREATEROLE"),
                                ("rolcreatedb", "CREATEDB")):
            if roles[0][flag]:
                lines.append(f"WARNING database role has {privilege}. Use a restricted application role")
    if settings.pool >= stats["capacity"]:
        lines.append("WARNING pool can exhaust server connections. Allow room for other workers and clients")
    if stats["blocked"]:
        lines.append(f"WARNING {stats['blocked']} sessions waiting on locks. Check blocking transactions")
    if stats["long_running"]:
        lines.append(f"WARNING {stats['long_running']} long transactions over {settings.long_transaction:g}s. "
                     "Keep transactions short")
    if stats["abandoned"]:
        lines.append(f"WARNING {stats['abandoned']} overdue idle transactions. Check for missing rollback or commit")
    group = db._replicas
    total = len(settings.replicas)
    healthy = len(group.available) if group else 0
    lines.append(f"Replicas available: {healthy}/{total}")
    if healthy < total:
        lines.append("WARNING replica unavailable or behind. Check streaming and replay lag")

    files = await asyncio.to_thread(history.read, folder / "migrations")
    applied = await _versions(db, files)
    pending = len(files) - applied
    lines.append(f"Migrations: {applied} applied, {pending} pending")
    if pending:
        lines.append("WARNING pending migrations. Review vector db inspect")
    expected = files[applied - 1].schema if applied else {}
    models = {meta_of(model).table for model in discover(folder)}
    live = await catalog(db, models | expected.keys() | {KEYS})
    if live.keys() - expected.keys():
        lines.append("WARNING untracked model tables. Check vector db schema diff before adopting a baseline")
    if any(live.get(name) != schema for name, schema in expected.items()):
        lines.append("WARNING schema drift from applied migrations. Run vector db schema diff")
    if models - live.keys():
        lines.append("WARNING missing model tables. Check vector db status before applying migrations")
    return "\n".join(lines)


async def diagnose(app, folder, action, operation=None):
    """Run diagnostics on the primary without starting any app handlers."""
    from vector2.data.analyze import analyze

    settings = app._config.database
    if settings is None:
        raise CliError("configure [database] in vector.toml before checking the database")
    if settings.kind != "postgres":
        from vector2.data.port import report

        return await report(settings, folder, action)
    async with open_db(settings, folder) as db, db.transaction(read_only=True):
        await db._run("SET LOCAL search_path = public", [])
        if action == "doctor":
            return await _doctor(db, settings, folder)
        return await analyze(db, app, operation)
