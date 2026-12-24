"""The SQL guard of the SQL adapters that are not PostgreSQL.

PostgreSQL checks statements in Rust (`_native.guarded_columns`). These
adapters check them here, with the same rules and the same messages. Values
never reach this text: they are bound as parameters, so the guard only has to
see the statement's own words.
"""

import re

from vector2.core.errors import DatabaseError, Forbidden
from vector2.data import tenant

# A quoted string, a quoted name, or a backquoted name: their words are not SQL.
_QUOTED = re.compile(r"'(?:[^']|'')*'|\"(?:[^\"]|\"\")*\"|`[^`]*`")
_STRING = re.compile(r"'(?:[^']|'')*'")
_WORD = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
_STATEMENTS = frozenset({"SELECT", "INSERT", "UPDATE", "DELETE"})
# Words that read files, run other commands, sleep or change the schema or the locks.
_REFUSED = frozenset({
    "ATTACH", "DETACH", "PRAGMA", "VACUUM", "LOAD_EXTENSION", "LOAD_FILE", "OUTFILE",
    "DUMPFILE", "SLEEP", "BENCHMARK", "GET_LOCK", "RELEASE_LOCK", "IS_FREE_LOCK", "CALL",
    "DO", "HANDLER", "LOCK", "UNLOCK", "PREPARE", "EXECUTE", "DEALLOCATE", "RENAME",
    "GRANT", "REVOKE", "CREATE", "DROP", "ALTER", "TRUNCATE",
})
_REFUSED_TEXT = "SQL guard refused the statement. Use only SELECT, INSERT, UPDATE or DELETE, one statement, no comments, and a WHERE clause for updates and deletes"


def check(text: str, allow_all: bool) -> None:
    """Refuse a statement that is not one plain SELECT, INSERT, UPDATE or DELETE.

    `text` has no values in it. Quoted strings and names are skipped, so a
    word in a literal does not count as SQL."""
    bare = _QUOTED.sub(" ", text)
    if any(mark in bare for mark in (";", "--", "/*", "#", "?", "$", "@", ":")):
        raise DatabaseError(_REFUSED_TEXT)
    words = [word.upper() for word in _WORD.findall(bare)]
    if not words or words[0] not in _STATEMENTS or _REFUSED.intersection(words):
        raise DatabaseError(_REFUSED_TEXT)
    if words[0] in ("UPDATE", "DELETE") and "WHERE" not in words and not allow_all:
        raise DatabaseError(_REFUSED_TEXT + ". Set allow_all=True only for a whole-table change")


def gives_rows(text: str) -> bool:
    """Whether a statement that passed `check` answers with rows: it is no write without RETURNING."""
    words = [word.upper() for word in _WORD.findall(_QUOTED.sub(" ", text))]
    return words[0] == "SELECT" or "RETURNING" in words


def refuse_tenant_tables(text: str) -> None:
    """Raw SQL that names a table with a tenant column is refused, unless the
    code runs inside `unscoped()`. Such SQL could read rows of every tenant,
    and the adapter cannot add the tenant predicate to text it does not parse.
    Views over those tables are not detected (see the report of P65)."""
    if tenant.is_unscoped():
        return
    protected = {name.lower() for name in tenant.protected_tables()}
    if not protected:
        return
    words = {word.lower() for word in _WORD.findall(_STRING.sub(" ", text))}
    if words & protected:
        raise Forbidden("Use unscoped() for raw SQL in a tenant database")
