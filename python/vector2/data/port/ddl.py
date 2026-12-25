"""CREATE statements for the models, for SQLite and MySQL.

The same models make the same tables as `vector2.data.schema` does for
PostgreSQL. Differences: SQLite keeps foreign keys inside CREATE TABLE and
MySQL adds them after all tables exist. MySQL text that is a key, is unique or
is indexed needs a length, so it becomes VARCHAR(255).
"""

from collections.abc import Iterable, Iterator

from vector2.data.model import ColumnMeta, Meta, Model, constraint, meta_of, quoted
from vector2.data.schema import _ON_DELETE

# Dialects are plain dicts here, to keep this module free of driver imports.
# `types` maps each model column type to the SQL type of the dialect.


def create_statements(models: Iterable[type[Model]], dialect: "object") -> list[str]:
    """One statement each. Indexes come after the tables."""
    metas = list(dict.fromkeys(map(meta_of, models)))
    tables = [_table(meta, dialect) for meta in metas]
    indexes = [sql for meta in metas for sql in _indexes(meta)]
    if dialect.name == "sqlite":
        return tables + indexes
    indexes += [sql for meta in metas for sql in _searches(meta)]
    references = [sql for meta in metas for sql in _references(meta)]
    return tables + indexes + references


def _table(meta: Meta, dialect) -> str:
    indexed = _indexed(meta)
    integer_key = dialect.name == "sqlite" and meta.key.made == "key" and meta.key.sql_type == "bigint"
    lines = [_column(meta, column, dialect, indexed, integer_key) for column in meta.columns.values()]
    if not integer_key:
        lines.append(f"CONSTRAINT {quoted(constraint(meta.table, (), 'pkey'))} PRIMARY KEY ({quoted(meta.key.name)})")
    for column in meta.columns.values():
        if column.checks:
            check = " AND ".join(column.checks)
            if dialect.name == "sqlite":
                # SQLite counts characters with length(); it has no char_length.
                check = check.replace("char_length(", "length(")
            lines.append(f"CONSTRAINT {quoted(constraint(meta.table, (column.name,), 'check'))} CHECK ({check})")
    for fields in meta.unique_keys:
        name = quoted(constraint(meta.table, fields, "key"))
        lines.append(f"CONSTRAINT {name} UNIQUE ({', '.join(map(quoted, fields))})")
    if dialect.name == "sqlite":
        lines += list(_sqlite_references(meta))
    return f"CREATE TABLE {quoted(meta.table)} (\n  " + ",\n  ".join(lines) + "\n)"


def _column(meta: Meta, column: ColumnMeta, dialect, indexed: set[str], integer_key: bool) -> str:
    kind = dialect.types[column.sql_type]
    if column.sql_type == "text" and dialect.name == "mysql" and column.name in indexed:
        kind = "VARCHAR(255)"
    if integer_key and column.name == meta.key.name:
        return f"{quoted(column.name)} INTEGER PRIMARY KEY"
    if column.made == "key" and column.sql_type == "bigint" and dialect.name == "mysql":
        return f"{quoted(column.name)} BIGINT NOT NULL AUTO_INCREMENT"
    if column.made == "now":
        rest = f" NOT NULL DEFAULT {dialect.now_default}"
    elif column.made == "version":
        rest = " NOT NULL DEFAULT 1"
    else:
        rest = "" if column.nullable else " NOT NULL"
    return f"{quoted(column.name)} {kind}{rest}"


def _indexed(meta: Meta) -> set[str]:
    """Columns that a MySQL index or key needs with a length."""
    names = {meta.key.name}
    if meta.tenant_name:
        names.add(meta.tenant_name)
    for fields in meta.unique_keys:
        names.update(fields)
    for column in meta.columns.values():
        if column.index or column.ref:
            names.add(column.name)
    for group in meta.index:
        names.update(group)
    return names


def _indexes(meta: Meta) -> Iterator[str]:
    single = [
        (column.name,) for column in meta.columns.values()
        if column.index and (column.name,) not in meta.unique_keys
    ]
    for columns in dict.fromkeys([*single, *meta.index]):
        name = constraint(meta.table, columns, "idx")
        yield f"CREATE INDEX {quoted(name)} ON {quoted(meta.table)} ({', '.join(map(quoted, columns))})"


def _searches(meta: Meta) -> Iterator[str]:
    for column in meta.columns.values():
        if column.searchable:
            name = constraint(meta.table, (column.name,), "search")
            yield f"CREATE FULLTEXT INDEX {quoted(name)} ON {quoted(meta.table)} ({quoted(column.name)})"


def _sqlite_references(meta: Meta) -> Iterator[str]:
    for column in meta.columns.values():
        if column.ref:
            other = meta.target(column)
            yield (
                f"CONSTRAINT {quoted(constraint(meta.table, (column.name,), 'fkey'))} "
                f"FOREIGN KEY ({quoted(column.name)}) REFERENCES {quoted(other.table)} "
                f"({quoted(other.key.name)}) ON DELETE {_ON_DELETE[column.ref.on_delete]}"
            )


def _references(meta: Meta) -> Iterator[str]:
    for column in meta.columns.values():
        if column.ref:
            other = meta.target(column)
            rule = (
                f"FOREIGN KEY ({quoted(column.name)}) REFERENCES {quoted(other.table)} "
                f"({quoted(other.key.name)}) ON DELETE {_ON_DELETE[column.ref.on_delete]}"
            )
            yield f"ALTER TABLE {quoted(meta.table)} ADD CONSTRAINT {quoted(constraint(meta.table, (column.name,), 'fkey'))} {rule}"
