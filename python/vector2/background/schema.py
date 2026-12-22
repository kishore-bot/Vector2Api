"""PostgreSQL tables for background work. Every table is tenant-scoped.

`install` creates them with IF NOT EXISTS. `check` raises StartupError when one
is missing. The tables are not yet listed in the migration catalog, so the
migration flow does not create them; see the phase record.
"""

from vector2.core.errors import StartupError

LEASES = "vector2_leases"
FLOW_RUNS = "vector2_flow_runs"
FLOW_STEPS = "vector2_flow_steps"
BATCH_RUNS = "vector2_batch_runs"
SUBSCRIPTIONS = "vector2_webhook_subscriptions"
DELIVERIES = "vector2_webhook_deliveries"
TABLES = (LEASES, FLOW_RUNS, FLOW_STEPS, BATCH_RUNS, SUBSCRIPTIONS, DELIVERIES)

DDL = (
    f"""CREATE TABLE IF NOT EXISTS {LEASES} (
        tenant text NOT NULL CHECK (octet_length(tenant) BETWEEN 1 AND 1024),
        name text NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 256),
        holder text NOT NULL CHECK (octet_length(holder) BETWEEN 1 AND 256),
        token bigint NOT NULL CHECK (token >= 1),
        lease_until timestamptz NOT NULL,
        PRIMARY KEY (tenant, name)
    )""",
    f"""CREATE TABLE IF NOT EXISTS {FLOW_RUNS} (
        id text PRIMARY KEY CHECK (octet_length(id) BETWEEN 1 AND 64),
        tenant text NOT NULL CHECK (octet_length(tenant) BETWEEN 1 AND 1024),
        saga text NOT NULL CHECK (octet_length(saga) BETWEEN 1 AND 128),
        state text NOT NULL CHECK (state IN ('running', 'compensating', 'done', 'failed', 'compensated')),
        input text NOT NULL CHECK (octet_length(input) <= 65536),
        error text CHECK (octet_length(error) <= 512),
        created timestamptz NOT NULL DEFAULT clock_timestamp(),
        updated timestamptz NOT NULL DEFAULT clock_timestamp()
    )""",
    f"CREATE INDEX IF NOT EXISTS vector2_flow_runs_tenant ON {FLOW_RUNS} (tenant, state)",
    f"""CREATE TABLE IF NOT EXISTS {FLOW_STEPS} (
        run_id text NOT NULL REFERENCES {FLOW_RUNS}(id) ON DELETE CASCADE,
        position bigint NOT NULL CHECK (position >= 0),
        step text NOT NULL CHECK (octet_length(step) BETWEEN 1 AND 128),
        state text NOT NULL CHECK (state IN ('done', 'failed', 'undone')),
        output text CHECK (octet_length(output) <= 65536),
        error text CHECK (octet_length(error) <= 512),
        updated timestamptz NOT NULL DEFAULT clock_timestamp(),
        PRIMARY KEY (run_id, position)
    )""",
    f"""CREATE TABLE IF NOT EXISTS {BATCH_RUNS} (
        id text PRIMARY KEY CHECK (octet_length(id) BETWEEN 1 AND 64),
        tenant text NOT NULL CHECK (octet_length(tenant) BETWEEN 1 AND 1024),
        name text NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 128),
        state text NOT NULL CHECK (state IN ('running', 'done')),
        cursor text CHECK (octet_length(cursor) <= 1024),
        processed bigint NOT NULL DEFAULT 0 CHECK (processed >= 0),
        total bigint CHECK (total >= 0),
        updated timestamptz NOT NULL DEFAULT clock_timestamp()
    )""",
    f"""CREATE TABLE IF NOT EXISTS {SUBSCRIPTIONS} (
        id text PRIMARY KEY CHECK (octet_length(id) BETWEEN 1 AND 64),
        tenant text NOT NULL CHECK (octet_length(tenant) BETWEEN 1 AND 1024),
        event text NOT NULL CHECK (octet_length(event) BETWEEN 1 AND 256),
        url text NOT NULL CHECK (octet_length(url) <= 2048),
        -- Sealed by the vault: a 512-character secret becomes about 750 characters. Tables made
        -- before this change keep the old 512 limit; the migration for them is not written yet.
        secret text NOT NULL CHECK (octet_length(secret) BETWEEN 16 AND 2048),
        active boolean NOT NULL DEFAULT true,
        created timestamptz NOT NULL DEFAULT clock_timestamp()
    )""",
    f"CREATE INDEX IF NOT EXISTS vector2_webhook_subscriptions_event ON {SUBSCRIPTIONS} (tenant, event)",
    f"""CREATE TABLE IF NOT EXISTS {DELIVERIES} (
        id text PRIMARY KEY CHECK (octet_length(id) BETWEEN 1 AND 64),
        tenant text NOT NULL CHECK (octet_length(tenant) BETWEEN 1 AND 1024),
        subscription_id text NOT NULL REFERENCES {SUBSCRIPTIONS}(id) ON DELETE CASCADE,
        event text NOT NULL CHECK (octet_length(event) BETWEEN 1 AND 256),
        body text NOT NULL CHECK (octet_length(body) <= 65536),
        state text NOT NULL CHECK (state IN ('pending', 'done', 'dead')),
        attempts bigint NOT NULL DEFAULT 0 CHECK (attempts >= 0),
        last_status bigint,
        last_error text CHECK (octet_length(last_error) <= 512),
        created timestamptz NOT NULL DEFAULT clock_timestamp(),
        finished timestamptz
    )""",
    f"CREATE INDEX IF NOT EXISTS vector2_webhook_deliveries_state ON {DELIVERIES} (tenant, state)",
)


async def install(db) -> None:
    """Create the background tables. Safe to run more than once."""
    for sql in DDL:
        await db._run(sql, [], internal=True)


async def check(db) -> None:
    """Require every background table. Raises StartupError when one is missing."""
    names = ", ".join(f"'public.{name}'" for name in TABLES)
    rows, _ = await db._run(
        f"SELECT count(*) FILTER (WHERE to_regclass(t) IS NULL) AS missing "
        f"FROM unnest(ARRAY[{names}]::text[]) AS t",
        [], internal=True,
    )
    if rows[0]["missing"]:
        raise StartupError("background tables are missing. Create them with vector2.background.schema.install")
