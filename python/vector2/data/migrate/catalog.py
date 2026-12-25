"""Read the same PostgreSQL representation for models and live tables."""

import importlib
import sys
from pathlib import Path

from vector2.core.errors import CliError
from vector2.data.model import Model, meta_of
from vector2.data.schema import create_sql

KEYS = "vector2_idempotency"
HISTORY = "vector2_migrations"
KEYS_TABLE = f"""CREATE TABLE {KEYS} (
    tenant text NOT NULL,
    route text NOT NULL,
    key text NOT NULL,
    digest text NOT NULL,
    answer text,
    made timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant, route, key)
)"""
JOBS = "vector2_jobs"
SCHEDULES = "vector2_job_schedules"
JOB_PAYLOADS = "vector2_job_payloads"
JOB_TABLES = {JOBS, SCHEDULES, JOB_PAYLOADS}
KEYS_MADE_INDEX = {"vector2_idempotency_made": " USING btree (made)"}
_OLD_PENDING_INDEX = " USING btree (state, name, priority, due_at, id)"
JOB_CLAIM_INDEXES = {
    "vector2_jobs_pending": " USING btree (name, priority DESC, due_at, id) WHERE (state = 'pending'::text)",
    "vector2_jobs_crashed": " USING btree (name, lease_until, id) "
                            "WHERE ((state = 'running'::text) AND (attempt > retries))",
}
JOB_DDL = (
    f"""CREATE TABLE {JOBS} (
        id text PRIMARY KEY,
        name text NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 256),
        schema text NOT NULL CHECK (octet_length(schema) BETWEEN 1 AND 128),
        tenant text CHECK (octet_length(tenant) <= 1024),
        user_id text CHECK (octet_length(user_id) <= 1024),
        state text NOT NULL CHECK (state IN ('pending', 'running', 'done', 'dead')),
        attempt bigint NOT NULL CHECK (attempt BETWEEN 1 AND 1001),
        retries bigint NOT NULL CHECK (retries BETWEEN 0 AND 1000),
        priority bigint NOT NULL CHECK (priority BETWEEN -32768 AND 32767),
        due_at timestamptz NOT NULL,
        generation bigint NOT NULL,
        lease_until timestamptz,
        mismatch_since timestamptz,
        finished_at timestamptz,
        error_type text CHECK (octet_length(error_type) <= 128),
        error_code text CHECK (octet_length(error_code) <= 128),
        error_place text CHECK (octet_length(error_place) <= 256),
        schedule_key text CHECK (octet_length(schedule_key) <= 256),
        scheduled_for timestamptz,
        UNIQUE (schedule_key, scheduled_for)
    )""",
    *(f"CREATE INDEX {name} ON {JOBS}{definition}" for name, definition in JOB_CLAIM_INDEXES.items()),
    *(f"CREATE INDEX {name} ON {KEYS}{definition}" for name, definition in KEYS_MADE_INDEX.items()),
    f"CREATE INDEX vector2_jobs_running ON {JOBS} (state, name, lease_until)",
    f"CREATE INDEX vector2_jobs_finished ON {JOBS} (state, finished_at, id)",
    f"""CREATE TABLE {JOB_PAYLOADS} (
        id text PRIMARY KEY REFERENCES {JOBS}(id) ON DELETE CASCADE,
        payload text NOT NULL CHECK (octet_length(payload) <= 65536)
    )""",
    f"""CREATE TABLE {SCHEDULES} (
        schedule_key text PRIMARY KEY CHECK (octet_length(schedule_key) BETWEEN 1 AND 256),
        next_at timestamptz NOT NULL
    )""",
)


def legacy_jobs(spec):
    """Return the initial P35 queue layout for validation of immutable history."""
    return spec | {
        "columns": {name: value for name, value in spec["columns"].items() if name != "mismatch_since"},
        "indexes": {name: value for name, value in spec["indexes"].items() if name not in JOB_CLAIM_INDEXES}
        | {"vector2_jobs_pending": _OLD_PENDING_INDEX},
    }


# Modules of the framework with tables. Each has MODELS and loads only when an app uses it.
FRAMEWORK_MODELS = (
    "vector2.authz.stored",
    "vector2.webhooks.stored",
    "vector2.login.stored",
    "vector2.data.audit",
    "vector2.payments.stored",
)


def discover(folder: Path) -> list[type[Model]]:
    """Load feature model modules and include local classes and their references."""
    root = folder.resolve()
    for file in sorted(root.glob("features/*/models.py")):
        if file.parent.name.isidentifier():
            module = importlib.import_module(f"features.{file.parent.name}.models")
            if Path(module.__file__).resolve() != file.resolve():
                raise CliError(f"wrong feature module for {file}, check the project path")
    pending = []
    for cls in Model.__subclasses__():
        mod = sys.modules.get(cls.__module__)
        file = getattr(mod, "__file__", None)
        if not file or vars(mod).get(cls.__name__) is not cls:
            continue
        path = Path(file).resolve()
        if path.is_relative_to(root) and not any(p.startswith(".") for p in path.relative_to(root).parts):
            pending.append(cls)
    for name in FRAMEWORK_MODELS:
        # Imported only by an app that uses the feature, so its tables belong to the app.
        pending.extend(getattr(sys.modules.get(name), "MODELS", ()))
    found = {}
    while pending:
        cls = pending.pop()
        meta = meta_of(cls)
        if found.get(meta.table) is cls:
            continue
        if meta.table in JOB_TABLES or meta.table in (KEYS, HISTORY) or meta.table in found:
            raise CliError(f"duplicate or reserved table {meta.table}, choose a different name")
        found[meta.table] = cls
        pending.extend(meta.target(c).cls for c in meta.columns.values() if c.ref)
    return [found[name] for name in sorted(found)]


# Only inspect owned names. Never infer a DROP from a foreign table.
_CATALOG = """
WITH owned AS MATERIALIZED (
 SELECT oid, relname::text AS t, relkind, relpersistence FROM pg_class
 WHERE relnamespace = {namespace} AND relname IN ({names})
)
SELECT t, 'table' AS kind, '' AS name, relkind::text || relpersistence::text AS value FROM owned
UNION ALL
SELECT t, 'columns', a.attname::text,
 format_type(a.atttypid,a.atttypmod) ||
 CASE a.attidentity WHEN 'd' THEN ' GENERATED BY DEFAULT AS IDENTITY'
 WHEN 'a' THEN ' GENERATED ALWAYS AS IDENTITY' ELSE '' END ||
 CASE WHEN a.attnotnull THEN ' NOT NULL' ELSE '' END ||
 CASE WHEN a.attgenerated <> '' THEN ' GENERATED ' || a.attgenerated::text ELSE '' END ||
 coalesce(' DEFAULT ' || pg_get_expr(d.adbin,d.adrelid), '')
 FROM owned JOIN pg_attribute a ON a.attrelid=owned.oid
 LEFT JOIN pg_attrdef d ON d.adrelid=owned.oid AND d.adnum=a.attnum
 WHERE a.attnum>0 AND NOT a.attisdropped
UNION ALL
SELECT t, 'rules', c.conname::text, pg_get_constraintdef(c.oid)
 FROM owned JOIN pg_constraint c ON c.conrelid=owned.oid WHERE c.contype <> 'n'
UNION ALL
SELECT t, 'indexes', i.relname::text,
 CASE WHEN x.indisunique THEN 'UNIQUE ' ELSE '' END ||
 CASE WHEN NOT x.indisvalid THEN 'INVALID ' ELSE '' END ||
 substring(pg_get_indexdef(i.oid) from ' USING .*')
 FROM owned JOIN pg_index x ON x.indrelid=owned.oid JOIN pg_class i ON i.oid=x.indexrelid
 WHERE NOT EXISTS (SELECT FROM pg_constraint c WHERE c.conindid=i.oid AND c.conrelid=owned.oid)
LIMIT 10001
"""


async def catalog(db, names, temporary=False):
    """Read a bounded snapshot in the public schema or the connection's temporary schema."""
    if not names:
        return {}
    if len(names) > 1000:
        raise CliError("too many tables for one migration, split the project")
    namespace = "pg_my_temp_schema()" if temporary else "'public'::regnamespace"
    places = ",".join(f"${n+1}::text::name" for n in range(len(names)))
    rows, _ = await db._run(_CATALOG.format(namespace=namespace, names=places), sorted(names))
    if len(rows) > 10000:
        raise CliError("schema exceeds 10000 entries, split the project")
    result = {}
    for row in rows:
        table = result.setdefault(row["t"], {"columns": {}, "rules": {}, "indexes": {}})
        if row["kind"] == "table":
            if row["value"] != ("rt" if temporary else "rp"):
                raise CliError(f"{row['t']} is not a regular table, check its name")
        else:
            table[row["kind"]][row["name"]] = row["value"]
    return result


class _Discard(Exception):
    pass


async def desired(db, models, *, jobs=False):
    """Compile model SQL in a savepoint and remove the temporary objects before live reads."""
    try:
        async with db.transaction():
            for sql in [KEYS_TABLE, *(JOB_DDL if jobs else ()), *create_sql(models)]:
                await db._run(sql.replace("CREATE TABLE ", "CREATE TEMP TABLE ", 1)
                              if sql.startswith("CREATE TABLE ") else sql, [])
            names = {KEYS, *(meta_of(m).table for m in models)}
            result = await catalog(db, names | (JOB_TABLES if jobs else set()), True)
            raise _Discard
    except _Discard:
        return result
