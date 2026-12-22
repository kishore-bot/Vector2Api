"""Model-driven PostgreSQL migrations. Only the CLI and dev loader enter here."""

import asyncio
from pathlib import Path

from vector2.core.errors import CliError, DatabaseError, VectorError
from vector2.data.db import open_db

from . import history
from .catalog import HISTORY, JOB_TABLES, JOBS, KEYS, catalog, desired, discover, legacy_jobs
from .plan import plan

_LOG = f"public.{HISTORY}"


async def _versions(db, files):
    rows, _ = await db._run(f"SELECT to_regclass('{_LOG}') IS NOT NULL AS present", [])
    if not rows[0]["present"]:
        return 0
    rows, _ = await db._run(f"SELECT version, checksum FROM {_LOG} ORDER BY version LIMIT 1001", [])
    if len(rows) > len(files) or any(
        row != {"version": item.version, "checksum": item.checksum}
        for row, item in zip(rows, files)
    ):
        raise CliError("migration history mismatch, restore missing or changed files before continuing")
    return len(rows)


def _difference(before, after):
    lines = []
    for table in sorted(before.keys() | after.keys()):
        if table not in before or table not in after:
            lines.append(("add " if table in after else "remove ") + table)
            continue
        for section in ("columns", "rules", "indexes"):
            old, new = before[table][section], after[table][section]
            for key in sorted(old.keys() | new.keys()):
                if old.get(key) != new.get(key):
                    lines.append(f"{table}.{key}: {old.get(key, 'absent')} -> {new.get(key, 'absent')}")
    return "\n".join(lines)


async def _ensure_empty(db, steps):
    for step in steps:
        if step.risk != "destructive":
            continue
        parts = step.sql.split()
        if step.sql.startswith("DROP TABLE "):
            source = parts[2]
        elif " DROP COLUMN " in step.sql:
            source = f"{parts[2]} WHERE {parts[-1]} IS NOT NULL"
        else:
            raise CliError("cannot reverse a type change safely, write a forward migration")
        rows, _ = await db._run(f"SELECT EXISTS (SELECT FROM {source}) AS occupied", [])
        if rows[0]["occupied"]:
            raise CliError("rollback would delete stored data, preserve it in a forward migration")


async def _execute(db, folder, models, action, name, approve, renames, config, *, jobs):
    await db._run("SET LOCAL search_path = public", [])
    rows, _ = await db._run("SELECT pg_try_advisory_xact_lock(22021, 1) AS acquired", [])
    if not rows[0]["acquired"]:
        raise CliError("a migration is already running, retry after it finishes")
    files = await asyncio.to_thread(history.read, folder)
    count = await _versions(db, files)
    current = files[count - 1].schema if count else {}
    latest = files[-1].schema if files else {}
    jobs = jobs or any(JOB_TABLES & item.schema.keys() for item in files)
    target = await desired(db, models, jobs=jobs)
    optional = JOB_TABLES | {KEYS}
    names = set(target).union(*(item.schema for item in files))
    live = await catalog(db, names)
    report = f"{config.flavor}: {count} applied, {len(files) - count} pending"
    if action in ("diff", "status"):
        diff = _difference(live, target)
        drift = _difference(live, current)
        if drift:
            report += "\nSchema drift from history:\n" + drift
        return report + ("\nModel changes:\n" + diff if diff else "\nModels match the database")
    baseline = action == "baseline"
    rollback = action == "rollback"
    if baseline:
        if count or len(files) > 1 or not live or live != {k: v for k, v in target.items() if k not in optional or k in live}:
            raise CliError("baseline needs an existing, exact match to the initial models. Run vector db schema diff")
        current = live
    elif current != live:
        raise CliError("schema drift, inspect with vector db schema diff or baseline an existing database:\n"
                       + _difference(live, current))

    if action in ("generate", "create", "migrate", "dev", "baseline") and latest != target:
        if config.flavor != "dev" and not baseline:
            raise CliError("generate migrations in dev and deploy the reviewed files")
        if files and baseline:
            raise CliError("baseline differs from the initial migration, check the model version")
        steps = plan(latest, target, renames)
        if action == "dev" and any(s.risk != "safe" for s in steps):
            raise CliError("review with vector db generate, use --rename old=new for a rename:\n" + _describe(steps))
        item = await asyncio.to_thread(history.append, folder, files, name, target, renames)
        files.append(item)
        latest = target
        report = f"Generated {item.version:04d}_{item.name}\n" + _describe(steps)
    elif renames:
        raise CliError("no new model changes to rename, check the latest migration")
    if action in ("generate", "create"):
        return report
    if not rollback and latest != target:
        raise CliError("models have unrecorded changes, run vector db generate in dev")
    if rollback:
        if not count:
            raise CliError("no applied migration to roll back")
        if count == 1:
            raise CliError("the initial migration protects idempotency records. Use a forward migration")
        previous = files[count - 2].schema
        if any(step.risk == "destructive" for step in plan(previous, current, files[count - 1].renames)):
            raise CliError("rollback cannot restore discarded values, use a backup or forward migration")
        batch = [(files[count - 1], files[count - 2].schema, files[count - 1].reverse())]
    else:
        batch = [(f, f.schema, f.renames) for f in files[count:]]
    if not batch:
        return report + "\nNo pending changes"
    changes = []
    key_versions = (target[KEYS], target[KEYS] | {"indexes": {}})
    queue_versions = ()
    if jobs:
        queue = {table: target[table] for table in JOB_TABLES}
        queue_versions = (queue, queue | {JOBS: legacy_jobs(queue[JOBS])})
    for item, schema, mappings in batch:
        if schema.get(KEYS) not in key_versions:
            raise CliError("idempotency schema mismatch, restore the original migration")
        queue = {table: schema[table] for table in JOB_TABLES & schema.keys()}
        if queue and queue not in queue_versions:
            raise CliError("job schema mismatch, restore the generated migration")
        steps = plan(current, schema, mappings)
        changes.append((item, schema, steps))
        current = schema
    all_steps = [step for _, _, steps in changes for step in steps]
    settings = config.database
    token = history.digest([config.flavor, settings.host, settings.port, settings.name,
                            rollback, baseline, count, [item.checksum for item, _, _ in changes],
                            [s.sql for s in all_steps]])
    review = _describe(all_steps) + f"\nReview for {config.flavor}, confirm with --approve {token}"
    if action == "inspect":
        return report + "\n" + review
    if (baseline or rollback or config.flavor != "dev" or any(s.risk != "safe" for s in all_steps)):
        if action == "dev" or approve != token:
            raise CliError(review)
    if approve and approve != token:
        raise CliError("stale approval, inspect the current migration again")
    if not count:
        await db._run(f"CREATE TABLE IF NOT EXISTS {_LOG} (version bigint PRIMARY KEY, "
                      "checksum text NOT NULL, applied_at timestamptz NOT NULL DEFAULT now())", [])
    for item, schema, steps in changes:
        if rollback:
            # Prevent a writer from adding data after the emptiness check.
            if any(s.risk == "destructive" for s in steps):
                for table in sorted(live.keys() - {KEYS}):
                    await db._run(f'LOCK TABLE public."{table}" IN ACCESS EXCLUSIVE MODE', [])
        for step in steps:
            if rollback:
                await _ensure_empty(db, [step])
            await db._run(step.sql, [])
        if await catalog(db, names) != schema:
            raise CliError("migration did not produce the expected schema, inspect the plan")
        if rollback:
            await db._run(f"DELETE FROM {_LOG} WHERE version=$1", [item.version])
        else:
            await db._run(f"INSERT INTO {_LOG} (version,checksum) VALUES ($1,$2)", [item.version, item.checksum])
    return report + f"\n{'Rolled back' if rollback else 'Applied'} {len(changes)} migration(s)"


def _describe(steps):
    return "\n".join(f"[{s.risk}] {s.reason}\n  {s.sql}" for s in steps)


async def run(app, folder: Path, action: str, *, name="", approve="", renames=None) -> str:
    """Plan or execute one CLI operation using the application's selected database."""
    config = app._config
    if action not in {"init", "create", "generate", "status", "diff", "inspect", "apply",
                      "rollback", "baseline", "migrate", "dev"}:
        raise CliError("unknown migration action, see vector db --help")
    path = folder / "migrations"
    try:
        if action == "init":
            path.mkdir(exist_ok=True)
            return "Initialized migrations. Run vector db generate"
        models = discover(folder)
        jobs = bool(getattr(app._graph, "jobs", ()))
        if action == "dev" and not models and not jobs and not app._graph.keys_db and not path.exists():
            return ""
        if not config.database:
            raise CliError("configure [database] in vector.toml before migrating")
        async with open_db(config.database, folder) as db, db.transaction():
            return await _execute(db, path, models, action, name, approve, renames or {}, config, jobs=jobs)
    except (DatabaseError, VectorError) as error:
        raise CliError(f"migration failed ({error.code}), check database permissions, data and schema diff") from None
    except OSError as error:
        raise CliError(f"cannot access migrations: {error.strerror}, check the project folder") from None
