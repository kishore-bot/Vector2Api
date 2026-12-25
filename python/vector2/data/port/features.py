"""What each database adapter can do, and what it lacks.

`vector db doctor` prints this table for the configured kind. The adapters
check it too, so a feature they lack fails with a clear message.
"""

from dataclasses import dataclass

# Each feature, with what a user sees when it is missing.
FEATURES: dict[str, str] = {
    "transactions": "transactions and savepoints (async with db.transaction())",
    "isolation_levels": "choosing an isolation level per transaction",
    "lock_for_update": "row locks with .lock() and lock=True",
    "sql_t_strings": 'db.sql(t"...") with the SQL guard',
    "foreign_keys": "foreign keys between tables (ref=...)",
    "create_tables": "creating tables from the models in tests",
    "migrations": "vector db migrate, apply and rollback (planner is PostgreSQL only)",
    "row_level_security": "database-enforced row isolation (PostgreSQL RLS)",
    "admin_sql": "db.admin_sql with an audit trail",
    "cache": 'worker-local query cache (cache="30s")',
    "replicas": "read replicas with replica=True",
    "jobs_and_events": "durable jobs, events and the outbox",
    "idempotency_keys": "Idempotency-Key replies stored in the database",
    "pgvector": "vector search for RAG and the AI ledger",
    "json_columns": "list and object fields stored as JSON",
    "soft_delete": "Deleted fields: delete marks the row, reads skip it, restore() brings it back",
    "linked": "Repo.linked(rows, Model.ref_field): the rows that Ref fields point at, in one query per 1000 keys",
    "load": "db.load(View, key): a row with its children in one statement",
    "set_many": "db.set_many(Model, field, {key: value}): one field of many rows, all or none",
    "decimal_order": "< > and ORDER BY on decimal fields, exact",
    "decimal_sum": "db.sum and db.avg of decimal fields, exact",
    "microsecond_times": "times kept to the microsecond (MongoDB keeps milliseconds)",
}

# Per adapter: the features it has (True) or lacks (False). SQLite and MySQL share a base.
_SQL_COMMON = {
    "transactions": True,
    "isolation_levels": False,
    "lock_for_update": False,
    "sql_t_strings": True,
    "foreign_keys": True,
    "create_tables": True,
    "migrations": False,
    "row_level_security": False,
    "admin_sql": False,
    "cache": False,
    "replicas": False,
    "jobs_and_events": False,
    "idempotency_keys": False,
    "pgvector": False,
    "json_columns": True,
    "soft_delete": True,
    "linked": True,
    "load": True,
    "set_many": True,
    "microsecond_times": True,
}

_TENANT_NOTE = (
    "tenant isolation is enforced by the adapter: a mandatory tenant predicate on every "
    "statement and refused raw SQL. This is weaker than PostgreSQL row-level security"
)


@dataclass(frozen=True)
class Adapter:
    kind: str
    label: str
    tenant: str
    features: dict[str, bool]

    def missing(self) -> list[str]:
        return [name for name in FEATURES if not self.features.get(name, False)]


ADAPTERS: dict[str, Adapter] = {
    "postgres": Adapter(
        "postgres",
        "PostgreSQL",
        "row-level security plus the tenant predicate",
        {name: True for name in FEATURES},
    ),
    "sqlite": Adapter(
        "sqlite",
        "SQLite",
        _TENANT_NOTE,
        dict(_SQL_COMMON) | {"decimal_order": True, "decimal_sum": True},
    ),
    "mysql": Adapter(
        "mysql",
        "MySQL",
        _TENANT_NOTE,
        _SQL_COMMON
        | {
            "isolation_levels": True,
            "lock_for_update": True,
            "soft_delete": True,
            "linked": True,
            "load": True,
            "decimal_order": True,
            "decimal_sum": True,
            "microsecond_times": True,
        },
    ),
    "neo4j": Adapter(
        "neo4j", "Neo4j", _TENANT_NOTE + " (a tenant predicate on every node and relationship)",
        {name: False for name in FEATURES}
        | {
            "transactions": True,
            "foreign_keys": True,
            "create_tables": True,
            "json_columns": True,
            "soft_delete": True,
            "linked": True,
            "load": True,
            "decimal_order": True,
            "microsecond_times": True,
        },
    ),
    "mongodb": Adapter(
        "mongodb",
        "MongoDB",
        _TENANT_NOTE + " (filter on every query, no $where)",
        {name: False for name in FEATURES}
        | {
            "transactions": True,  # needs a replica set, see the mongo module
            "isolation_levels": True,  # repeatable read and read committed only
            "create_tables": True,
            "json_columns": True,
            "soft_delete": True,
            "linked": True,
            "load": True,
            "decimal_order": True,
            "decimal_sum": True,
            "microsecond_times": False,
        },
    ),
}


def report(kind: str) -> str:
    """Lines for `vector db doctor` or `explain`: which features the adapter lacks."""
    adapter = ADAPTERS[kind]
    lines = [f"Database kind: {kind} ({adapter.label})", f"Tenants: {adapter.tenant}"]
    missing = adapter.missing()
    if not missing:
        lines.append("Features: all available")
    for name in missing:
        lines.append(f"Missing {name}: {FEATURES[name]}")
    return "\n".join(lines)


def require(kind: str, feature: str) -> None:
    """Raise a clear error when the adapter lacks the feature."""
    from vector2.core.errors import DatabaseError

    if not ADAPTERS[kind].features.get(feature, False):
        raise DatabaseError(
            f"{ADAPTERS[kind].label} does not support {FEATURES[feature]}. "
            "Use a PostgreSQL database for it, or see vector db doctor"
        )
