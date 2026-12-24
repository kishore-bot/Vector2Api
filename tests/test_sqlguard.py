"""PostgreSQL syntax and statement policy for handwritten SQL."""

import pytest

from vector2 import DatabaseError, Model, _native, key
from vector2.config.settings import Config
from vector2.data.db import open_db


PROHIBITED = (
    "CREATE TABLE notes (id integer)",
    "CREATE TEMP TABLE notes (id integer)",
    "CREATE TABLE notes AS SELECT 1 AS id",
    "CREATE VIEW notes AS SELECT 1 AS id",
    "CREATE MATERIALIZED VIEW notes AS SELECT 1 AS id",
    "CREATE INDEX notes_idx ON notes (id)",
    "CREATE SCHEMA example",
    "CREATE SEQUENCE notes_id_seq",
    "CREATE TYPE flag AS ENUM ('yes', 'no')",
    "CREATE DOMAIN note_id AS integer",
    "ALTER TABLE notes ADD COLUMN tag text",
    "ALTER TABLE notes RENAME TO archived_notes",
    "ALTER VIEW notes RENAME TO archived_notes",
    "ALTER SEQUENCE notes_id_seq RESTART",
    "DROP TABLE notes",
    "DROP VIEW notes",
    "DROP SCHEMA example",
    "DROP INDEX notes_idx",
    "TRUNCATE TABLE notes",
    "COMMENT ON TABLE notes IS 'example'",
    "GRANT SELECT ON notes TO PUBLIC",
    "REVOKE SELECT ON notes FROM PUBLIC",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "SAVEPOINT local_example",
    "RELEASE SAVEPOINT local_example",
    "ROLLBACK TO SAVEPOINT local_example",
    "LOCK TABLE notes IN ACCESS SHARE MODE",
    "SET application_name = 'example'",
    "SET LOCAL statement_timeout = '100ms'",
    "RESET application_name",
    "DISCARD TEMP",
    "PREPARE sample AS SELECT 1",
    "EXECUTE sample",
    "DEALLOCATE sample",
    "DECLARE sample CURSOR FOR SELECT 1",
    "FETCH NEXT FROM sample",
    "MOVE NEXT FROM sample",
    "CLOSE sample",
    "LISTEN sample",
    "NOTIFY sample",
    "UNLISTEN sample",
    "CHECKPOINT",
    "ANALYZE notes",
    "VACUUM notes",
    "REINDEX TABLE notes",
    "REFRESH MATERIALIZED VIEW notes",
    "CLUSTER notes USING notes_idx",
    "COPY notes FROM STDIN",
    "COPY (SELECT 1) TO STDOUT",
    "CALL fixture_procedure()",
    "DO $$ BEGIN NULL; END $$",
    "SELECT 1 AS id INTO notes",
    "SELECT 1 AS id INTO TEMP notes",
    "MERGE INTO notes USING updates ON notes.id = updates.id WHEN MATCHED THEN DELETE",
)

INVALID_OR_MULTIPLE = (
    "",
    "-- Empty statement",
    "/* Empty statement */",
    ";",
    "SELECT (",
    "SELECT 'unterminated",
    "SELECT E'unterminated",
    "SELECT $tag$unterminated",
    'SELECT "unterminated',
    "SELECT 1 /* unterminated",
    "SELECT 1\x00",
    "SELECT 1; SELECT 2",
    "SELECT 1; SELECT 2; SELECT 3;",
    "SELECT 1; INSERT INTO notes VALUES (2)",
    "INSERT INTO notes VALUES (1); SELECT 2",
    "SELECT 1; UPDATE notes SET id = 2 WHERE id = 1",
    "SELECT 1; DELETE FROM notes WHERE id = 1",
    "SELECT 1; -- comment\nSELECT 2",
    "SELECT 1; /* comment */ SELECT 2",
    "SELECT 1; /* outer /* inner */ end */ SELECT 2",
    "WITH n AS (SELECT 1) SELECT * FROM n; SELECT 2",
    "SELECT '雪'; SELECT 'é'",
    'SELECT "café" FROM "雪"; SELECT 2',
    r"SELECT E'it\'s a fixture'; SELECT 2",
    "SELECT $$opaque; text$$; SELECT 2",
    r"SELECT U&'caf\00E9'; SELECT 2",
)

WITHOUT_WHERE = (
    "UPDATE notes SET id = 2",
    "DELETE FROM notes",
    "update notes set id = 2",
    "delete from notes",
    "/* fixture */ UPDATE notes SET id = 2",
    "-- fixture\nDELETE FROM notes",
    "UPDATE notes SET id = 2 /* WHERE id = 1 */",
    "DELETE FROM notes -- WHERE id = 1",
    "UPDATE notes SET body = 'WHERE id = 1'",
    "UPDATE notes SET body = $$WHERE id = 1$$",
    'UPDATE notes SET "where" = 2',
    'DELETE FROM "where"',
    'UPDATE "café" SET "雪" = 2',
    'DELETE FROM "café"',
    "UPDATE notes SET id = 2 FROM updates",
    "DELETE FROM notes USING updates",
    "UPDATE notes SET id = (SELECT id FROM updates WHERE valid)",
    "DELETE FROM notes RETURNING (SELECT id FROM updates WHERE valid)",
    "WITH selected AS (SELECT id FROM updates WHERE valid) UPDATE notes SET id = 2",
    "WITH selected AS (SELECT id FROM updates WHERE valid) DELETE FROM notes",
    "WITH changed AS (UPDATE notes SET id = 2 RETURNING id) SELECT * FROM changed",
    "WITH changed AS (DELETE FROM notes RETURNING id) SELECT * FROM changed",
)

DANGEROUS_FUNCTIONS = (
    "SELECT set_config('application_name', 'sqlguard-fixture', false)",
    "SELECT pg_try_advisory_lock(0)",
    "SELECT pg_advisory_unlock_all()",
    "SELECT pg_notify('fixture', '')",
    "SELECT pg_sleep(0)",
    "SELECT pg_catalog.pg_sleep(0)",
    'SELECT "pg_catalog"."pg_sleep"(0)',
    "SELECT (SELECT pg_sleep(0))",
    "SELECT 1 FROM (SELECT pg_sleep(0)) AS fixture",
    "SELECT 1 WHERE EXISTS (SELECT pg_sleep(0))",
    "SELECT CASE WHEN false THEN pg_sleep(0) END",
    "WITH fixture AS (SELECT pg_sleep(0)) SELECT * FROM fixture",
    "SELECT * FROM pg_sleep(0)",
    "INSERT INTO notes (body) SELECT pg_sleep(0)",
    "UPDATE notes SET body = (SELECT pg_sleep(0)) WHERE id = 1",
    "DELETE FROM notes WHERE id = 1 RETURNING pg_sleep(0)",
)

ADMIN_ONLY = ("EXPLAIN SELECT 1", "EXPLAIN (FORMAT JSON) SELECT 1", "SHOW statement_timeout")


def test_rejection_corpus_has_at_least_100_distinct_cases():
    statements = PROHIBITED + INVALID_OR_MULTIPLE + WITHOUT_WHERE + DANGEROUS_FUNCTIONS + ADMIN_ONLY
    assert len(set(statements)) == len(statements) >= 100


def test_parser_limits_fail_closed():
    for sql in ("SELECT " + "(" * 25 + "1" + ")" * 25, "SELECT '" + "x" * 32768 + "'",
                "SELECT " + "1," * 1024 + "1", "SELECT 1\x00"):
        with pytest.raises(ValueError):
            _native.guard_sql(sql, False, False)


@pytest.mark.parametrize("sql", PROHIBITED + INVALID_OR_MULTIPLE + DANGEROUS_FUNCTIONS)
def test_forbidden_even_with_admin_and_allow_all(sql):
    for allow_all, admin in ((False, False), (True, False), (False, True), (True, True)):
        with pytest.raises(ValueError):
            _native.guard_sql(sql, allow_all, admin)


@pytest.mark.parametrize("sql", WITHOUT_WHERE)
def test_where_must_belong_to_the_mutation(sql):
    for admin in (False, True):
        with pytest.raises(ValueError):
            _native.guard_sql(sql, False, admin)
        assert _native.guard_sql(sql, True, admin) is None


@pytest.mark.parametrize("sql", ADMIN_ONLY)
def test_admin_statements(sql):
    with pytest.raises(ValueError):
        _native.guard_sql(sql, True, False)
    assert _native.guard_sql(sql, False, True) is None


def test_admin_explain_still_checks_its_query():
    with pytest.raises(ValueError):
        _native.guard_sql("EXPLAIN SELECT pg_sleep(0)", False, True)


@pytest.mark.parametrize("sql", (
    "SELECT 1",
    "SELECT 1;",
    "SELECT 1; -- tail",
    "SELECT 1; /* trailing ; text */",
    "SELECT $1::integer, $2::text",
    "SELECT id FROM notes WHERE id = ANY($1::integer[])",
    "SELECT id FROM notes ORDER BY id LIMIT $1 OFFSET $2",
    "SELECT id FROM notes WHERE id BETWEEN $1 AND $2",
    "SELECT * FROM notes WHERE body LIKE $1 ESCAPE '!'",
    "SELECT a.id FROM notes AS a JOIN updates AS b ON a.id = b.id",
    "SELECT * FROM (SELECT id FROM notes) AS n WHERE n.id = $1",
    "SELECT id FROM notes UNION ALL SELECT id FROM updates",
    "SELECT 1 FOR UPDATE",
    "SELECT 'DELETE FROM notes; -- comment'",
    "SELECT 'it''s a fixture'",
    r"SELECT E'it\'s a fixture'",
    r"SELECT U&'caf\00E9'",
    "SELECT $$; UPDATE notes SET id = 2;$$",
    "SELECT $body$/* nested text */; DROP TABLE notes$body$",
    "SELECT 'pg_sleep(0)'",
    "SELECT 1 /* SELECT pg_sleep(0); /* inner */ DROP TABLE notes */",
    "-- DELETE FROM notes\nSELECT 1",
    'SELECT "select", "where", "pg_sleep" FROM "safe table"',
    'SELECT "café" AS "雪" FROM "notes"',
    'SELECT "escaped""quote" FROM notes',
    'SELECT U&"caf\\00E9" FROM notes',
    "SELECT count(*), upper(body), coalesce(max(id), 0) FROM notes GROUP BY body",
    "INSERT INTO notes (id, body) VALUES ($1, $2) RETURNING id",
    "INSERT INTO notes DEFAULT VALUES",
    "INSERT INTO notes (id) SELECT id FROM updates WHERE valid",
    "INSERT INTO notes (id) VALUES ($1) ON CONFLICT (id) DO NOTHING",
    "UPDATE notes SET body = $1 WHERE id = $2 RETURNING id",
    "UPDATE notes SET id = updates.id FROM updates WHERE notes.id = updates.old_id",
    "DELETE FROM notes WHERE id = $1 RETURNING id",
    "DELETE FROM notes USING updates WHERE notes.id = updates.id",
    "WITH selected AS (SELECT $1::integer AS id) SELECT * FROM selected",
    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3) SELECT * FROM n",
    "WITH selected AS (SELECT id FROM updates) UPDATE notes SET id = $1 WHERE id IN (SELECT id FROM selected)",
    "WITH selected AS (SELECT id FROM updates) DELETE FROM notes WHERE id IN (SELECT id FROM selected)",
    "WITH changed AS (DELETE FROM notes WHERE id = $1 RETURNING id) SELECT * FROM changed",
))
def test_ordinary_sql_is_allowed(sql):
    assert _native.guard_sql(sql, False, False) is None


@pytest.mark.parametrize("sql", (
    "SELECT * FROM pg_class",
    'SELECT * FROM "pg_catalog"."pg_class"',
    r'SELECT * FROM U&"pg\005Fcatalog".pg_class',
    "SELECT 1 FROM notes, information_schema.tables",
    "SELECT 1 FROM notes JOIN pg_catalog.pg_class ON true",
    "SELECT 1 FROM (SELECT 1 FROM pg_toast.pg_toast_1) AS nested",
    "WITH nested AS (SELECT 1 FROM pg_settings) SELECT * FROM nested",
    "UPDATE notes SET body = 'safe' FROM pg_settings WHERE false",
    "DELETE FROM notes USING pg_settings WHERE false",
))
def test_system_reads_require_admin(sql):
    with pytest.raises(ValueError):
        _native.guard_sql(sql, False, False)
    assert _native.guard_sql(sql, False, True) is None


@pytest.mark.parametrize("sql", (
    "UPDATE pg_catalog.pg_class SET relname = relname WHERE false",
    'DELETE FROM "pg_settings" WHERE false',
    r'DELETE FROM U&"pg\005Fcatalog".pg_class WHERE false',
    "INSERT INTO information_schema.tables DEFAULT VALUES",
    "WITH skipped AS (DELETE FROM pg_toast.pg_toast_1 WHERE false RETURNING 1) SELECT 1",
))
def test_system_writes_refused_in_both_modes(sql):
    for admin in (False, True):
        with pytest.raises(ValueError):
            _native.guard_sql(sql, True, admin)


def test_accepted_cache_rechecks_flags():
    for sql, allow_all, admin in (
        ("DELETE FROM notes", True, False),
        ("SELECT * FROM pg_class", False, True),
    ):
        assert _native.guard_sql(sql, allow_all, admin) is None
        assert _native.guard_sql(sql, allow_all, admin) is None
        with pytest.raises(ValueError):
            _native.guard_sql(sql, False, False)


async def test_system_relation_refusal_preserves_open_transaction(database):
    settings = (
        "SELECT current_setting('statement_timeout') AS timeout, "
        "current_setting('search_path') AS path, current_user AS role"
    )
    async with open_db(Config({"database": database}).database) as db:
        async with db.transaction():
            before, _ = await db._run(settings, [])
            with pytest.raises(DatabaseError, match="SQL guard refused"):
                await db.sql(t"DELETE FROM pg_settings WHERE false")
            after, _ = await db._run(settings, [])
            assert after == before


async def test_qualified_columns_are_resolved_before_execution(database):
    async with open_db(Config({"database": database}).database) as db:
        await db._run("CREATE TABLE notes (version int, count int, rank int)", [])
        await db.sql(t"INSERT INTO notes VALUES (1, 2, 3)")
        await db._dicts(t"INSERT INTO notes AS n (version, count, rank) VALUES (4, 5, 6) RETURNING n.version")
        statement = t"SELECT n.version, n.count, n.rank FROM public.notes AS n WHERE n.version = 1"
        expected = [{"version": 1, "count": 2, "rank": 3}]
        assert await db._dicts(statement) == expected
        assert await db._dicts(statement) == expected
        assert await db._dicts(t"SELECT n.version FROM (SELECT version FROM notes) AS n WHERE n.version = 1") == [{"version": 1}]
        assert await db._dicts(t"WITH selected AS (SELECT version FROM notes WHERE version = 1) SELECT n.version FROM selected n") == [{"version": 1}]
        async with db.transaction():
            assert await db._dicts(t"SELECT n.version FROM notes n WHERE n.version = 1 FOR UPDATE OF n") == [{"version": 1}]
        with pytest.raises(DatabaseError, match="SQL guard refused"):
            await db._dicts(t"SELECT (n).version FROM notes AS n")
        await db._run("ALTER TABLE notes RENAME COLUMN version TO revision", [])
        with pytest.raises(DatabaseError):
            await db._dicts(statement)
        assert await db._dicts(t"SELECT n.revision FROM notes AS n WHERE n.revision = 1") == [{"revision": 1}]


async def test_guarded_projections_and_schema_qualified_columns(database):
    async with open_db(Config({"database": database}).database) as db:
        await db._run("CREATE TABLE public.notes (id int)", [])
        await db.sql(t"INSERT INTO public.notes VALUES (7)")
        assert await db._dicts(t"WITH x AS (SELECT * FROM notes) SELECT x.id FROM x") == [{"id": 7}]
        assert await db._dicts(t"SELECT x.id FROM (SELECT * FROM notes) x") == [{"id": 7}]
        assert await db._dicts(t"SELECT x.count FROM (SELECT count(*) FROM notes) x") == [{"count": 1}]
        assert await db._dicts(t"SELECT public.notes.id FROM public.notes") == [{"id": 7}]
        assert await db._dicts(t"""
            WITH RECURSIVE vector_column_proof_0 AS (SELECT * FROM notes)
            SELECT x.id FROM vector_column_proof_0 x
        """) == [{"id": 7}]
        async with db.transaction():
            with pytest.raises(DatabaseError, match=r'Cannot prove "x"\."id".*instead of \* in "x"'):
                await db._dicts(t"SELECT x.id FROM (SELECT * FROM notes CROSS JOIN notes other) x")
            with pytest.raises(DatabaseError, match=r'Cannot prove "picked"\."id".*instead of \* in "picked"'):
                await db._dicts(t"""
                    WITH RECURSIVE picked AS (SELECT * FROM pending), pending AS (SELECT 7 AS id)
                    SELECT picked.id FROM picked
                """)
            assert await db._dicts(t"""
                WITH RECURSIVE picked(id) AS (SELECT * FROM pending), pending AS (SELECT 7 AS id)
                SELECT picked.id FROM picked
            """) == [{"id": 7}]
            assert await db._dicts(t"SELECT n.id FROM notes n FOR UPDATE OF n") == [{"id": 7}]


async def test_model_columns_and_typed_names_share_current_schema_proof(database):
    class Note(Model, table="notes"):
        id: int = key()
        body: str

    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Note)
        await db.sql(t"INSERT INTO notes (body) VALUES ({'fixture'})")
        column = t"{Note.body}"
        assert await db._dicts(t"SELECT {column} FROM {Note}") == [{"body": "fixture"}]
        assert await db._dicts(t'SELECT "notes"."body" FROM "notes"') == [{"body": "fixture"}]
        with pytest.raises(DatabaseError, match=r'Cannot prove "notes"\."body"'):
            await db._dicts(t"SELECT {Note.body} FROM (SELECT id FROM {Note}) notes")
        await db._run("ALTER TABLE notes RENAME COLUMN body TO text", [])
        with pytest.raises(DatabaseError, match=r"could not resolve.*body"):
            await db._dicts(t"SELECT {Note.body} FROM {Note}")
        assert await db._dicts(t"SELECT n.text FROM notes n") == [{"text": "fixture"}]


async def test_sql_guard_preserves_binding_and_requires_explicit_allow_all(database, caplog):
    async with open_db(Config({"database": database}).database) as db:
        await db._run("CREATE TABLE notes (id integer PRIMARY KEY, body text)", [])
        body = "café ' ; -- literal /* fixture */"
        await db.sql(t"INSERT INTO notes (id, body) VALUES ({1}, {body})")
        await db.sql(t"INSERT INTO notes (id, body) VALUES ({2}, {body})")
        assert await db._dicts(t"SELECT body FROM notes WHERE id = {1}") == [{"body": body}]

        with pytest.raises(DatabaseError) as caught:
            await db._dicts(t"UPDATE notes SET body = 'sqlguard-private-fixture' RETURNING id")
        assert "sqlguard-private-fixture" not in str(caught.value)
        assert "sqlguard-private-fixture" not in caplog.text
        assert await db._dicts(t"SELECT body FROM notes ORDER BY id") == [{"body": body}, {"body": body}]

        updated = await db._dicts(t"UPDATE notes SET body = {'changed'} RETURNING id", allow_all=True)
        assert sorted(row["id"] for row in updated) == [1, 2]
        deleted = await db._dicts(t"DELETE FROM notes RETURNING id", allow_all=True)
        assert sorted(row["id"] for row in deleted) == [1, 2]
        assert await db._dicts(t"SELECT id FROM notes") == []
