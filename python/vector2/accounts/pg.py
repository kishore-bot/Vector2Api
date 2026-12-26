"""Accounts, lockout and reset tokens in PostgreSQL, kept per namespace (one app).

`PgAccounts` follows the rules of `accounts.service.Accounts`: the same
messages, the same lockout, the same single-use reset links, and a password
change signs out the old sessions. Its methods are async because each one is a
database call. A failed login is counted in its own committed step, before the
`Forbidden` is raised, so the count is not lost with the rollback.

Every table has forced row-level security keyed on the namespace that
`set_config` binds to the transaction. A query that forgets the namespace
still sees only its own rows.
"""

import asyncio
import hashlib
import secrets
import time
from collections.abc import Callable

from vector2.accounts import passwords
from vector2.accounts.service import FAILED, Account, normalize
from vector2.core.errors import Conflict, Forbidden, Invalid
from vector2.web.sessions import Sessions

ACCOUNTS = "vector2_auth.accounts"
STRIKES = "vector2_auth.strikes"
RESETS = "vector2_auth.reset_tokens"
RESET_CAPACITY = 10_000
_NAMESPACE = "vector2_auth.namespace"


def _policy(table: str) -> tuple[str, ...]:
    scope = f"namespace = NULLIF(pg_catalog.current_setting('{_NAMESPACE}', true), '')"
    return (
        f"ALTER TABLE {table} ENABLE ROW LEVEL SECURITY",
        f"ALTER TABLE {table} FORCE ROW LEVEL SECURITY",
        f"DROP POLICY IF EXISTS namespace_only ON {table}",
        f"CREATE POLICY namespace_only ON {table} USING ({scope}) WITH CHECK ({scope})",
    )


# Creates the tables, their row-level security and nothing else. Safe to run again.
SCHEMA = (
    "CREATE SCHEMA IF NOT EXISTS vector2_auth",
    f"""CREATE TABLE IF NOT EXISTS {ACCOUNTS} (
        namespace text NOT NULL CHECK (octet_length(namespace) BETWEEN 1 AND 128),
        username text NOT NULL CHECK (octet_length(username) BETWEEN 1 AND 64),
        password_hash text NOT NULL CHECK (octet_length(password_hash) BETWEEN 1 AND 1024),
        epoch bigint NOT NULL DEFAULT 0 CHECK (epoch >= 0),
        created double precision NOT NULL DEFAULT 0,
        PRIMARY KEY (namespace, username)
    )""",
    f"""CREATE TABLE IF NOT EXISTS {STRIKES} (
        namespace text NOT NULL CHECK (octet_length(namespace) BETWEEN 1 AND 128),
        username text NOT NULL CHECK (octet_length(username) BETWEEN 1 AND 64),
        strikes integer NOT NULL CHECK (strikes >= 0),
        first_at double precision NOT NULL,
        locked_until double precision NOT NULL DEFAULT 0,
        PRIMARY KEY (namespace, username)
    )""",
    f"""CREATE TABLE IF NOT EXISTS {RESETS} (
        namespace text NOT NULL CHECK (octet_length(namespace) BETWEEN 1 AND 128),
        token_hash text NOT NULL CHECK (octet_length(token_hash) = 64),
        username text NOT NULL CHECK (octet_length(username) BETWEEN 1 AND 64),
        expires double precision NOT NULL,
        PRIMARY KEY (namespace, token_hash)
    )""",
    *(sql for table in (ACCOUNTS, STRIKES, RESETS) for sql in _policy(table)),
)


async def install_accounts(db) -> None:
    """Creates the account tables with their row-level security. Safe to run again."""
    for sql in SCHEMA:
        await db._run(sql, [])


def _digest(token: str) -> str:
    return hashlib.sha256(token.encode("utf-8")).hexdigest()


class PgAccounts:
    """Accounts, lockout and reset tokens for one namespace. `lockout` values are seconds."""

    def __init__(self, db, sessions: Sessions, *, namespace: str, limit: int = 5, window: float = 900,
                 lock: float = 900, lifetime: float = 1800, clock: Callable[[], float] = time.time) -> None:
        if type(namespace) is not str or not 1 <= len(namespace) <= 128:
            raise ValueError("an accounts namespace needs 1 to 128 characters")
        if limit < 1 or window <= 0 or lock <= 0 or lifetime <= 0:
            raise ValueError("accounts need limit >= 1 and positive window, lock and lifetime")
        self._db = db
        self._sessions = sessions
        self._namespace = namespace
        self._limit, self._window, self._lock, self._lifetime = limit, window, lock, lifetime
        self._clock = clock

    async def _bind(self) -> None:
        await self._db._run("SELECT pg_catalog.set_config($1, $2, true)", [_NAMESPACE, self._namespace])

    async def _account(self, username: str) -> Account | None:
        rows, _ = await self._db._run(
            f"SELECT username, password_hash, epoch, created FROM {ACCOUNTS} WHERE namespace = $1 AND username = $2",
            [self._namespace, username],
        )
        if not rows:
            return None
        row = rows[0]
        return Account(row["username"], row["password_hash"], row["epoch"], row["created"])

    async def register(self, username: str, password: str) -> None:
        """Creates an account. Raises `Conflict` when the name is taken."""
        name = normalize(username)
        passwords.check_policy(password)
        digest = await asyncio.to_thread(passwords.hash_password, password)
        async with self._db.transaction():
            await self._bind()
            rows, _ = await self._db._run(
                f"INSERT INTO {ACCOUNTS} (namespace, username, password_hash, epoch, created) "
                "VALUES ($1, $2, $3, 0, $4) ON CONFLICT (namespace, username) DO NOTHING RETURNING username",
                [self._namespace, name, digest, self._clock()],
            )
        if not rows:
            raise Conflict("that username is taken")

    async def login(self, username: object, password: object) -> str:
        """The session token for a correct login. Every failure raises the same `Forbidden`."""
        try:
            name = normalize(username)
        except Invalid:
            name = ""
        async with self._db.transaction():
            await self._bind()
            account = await self._account(name) if name else None
            stored = account.password_hash if account is not None else await asyncio.to_thread(passwords.dummy_hash)
            matches = await asyncio.to_thread(passwords.verify_password,
                                              password if isinstance(password, str) else "", stored)
            locked = bool(name) and await self._locked(name)
            ok = account is not None and not locked and matches
            if ok:
                await self._db._run(f"DELETE FROM {STRIKES} WHERE namespace = $1 AND username = $2",
                                    [self._namespace, name])
            elif account is not None and not locked:
                await self._strike(name)
        # Raised after the commit, so a failed attempt is kept in the count.
        if not ok:
            raise Forbidden(FAILED)
        return self._sessions.seal({"uid": name, "epoch": account.epoch})

    async def session_user(self, token: str | None) -> str | None:
        """The username of a valid session, or None. A session from before the last password change is not valid."""
        data = self._sessions.open(token)
        uid = data.get("uid") if data is not None else None
        if not isinstance(uid, str):
            return None
        async with self._db.transaction():
            await self._bind()
            account = await self._account(uid)
        if account is None or data.get("epoch") != account.epoch:
            return None
        return account.username

    async def change_password(self, username: str, old: str, new: str) -> None:
        """Changes the password after the old one is checked. Signs out the other sessions."""
        name = normalize(username)
        passwords.check_policy(new)
        async with self._db.transaction():
            await self._bind()
            account = await self._account(name)
            stored = account.password_hash if account is not None else await asyncio.to_thread(passwords.dummy_hash)
            matches = await asyncio.to_thread(passwords.verify_password, old, stored)
            # A wrong old password counts toward the lockout, as a failed login does.
            locked = await self._locked(name)
            ok = account is not None and not locked and matches
            if ok:
                await self._set_hash(name, await asyncio.to_thread(passwords.hash_password, new))
            elif account is not None and not locked:
                await self._strike(name)
        # Raised after the commit, so a failed attempt is kept in the count.
        if not ok:
            raise Forbidden(FAILED)

    async def request_reset(self, username: object) -> str | None:
        """A reset token for an existing account, or None. Answer the same way in both cases."""
        try:
            name = normalize(username)
        except Invalid:
            return None
        async with self._db.transaction():
            await self._bind()
            if await self._account(name) is None:
                return None
            return await self._issue(name)

    async def reset_password(self, token: object, new: str) -> None:
        """Sets a new password with a reset token, which is used up at once. The policy is checked first."""
        passwords.check_policy(new)
        digest = _digest(token) if isinstance(token, str) and token.isascii() and len(token) <= 128 else None
        done = False
        async with self._db.transaction():
            await self._bind()
            if digest is not None:
                rows, _ = await self._db._run(
                    f"DELETE FROM {RESETS} WHERE namespace = $1 AND token_hash = $2 RETURNING username, expires",
                    [self._namespace, digest],
                )
                if rows and rows[0]["expires"] > self._clock() and await self._account(rows[0]["username"]):
                    name = rows[0]["username"]
                    await self._set_hash(name, await asyncio.to_thread(passwords.hash_password, new))
                    await self._db._run(f"DELETE FROM {STRIKES} WHERE namespace = $1 AND username = $2",
                                        [self._namespace, name])
                    done = True
        if not done:
            raise Forbidden("this reset link is wrong, expired or used. Ask for a new one")

    async def _set_hash(self, name: str, digest: str) -> None:
        """Inside a transaction. The epoch goes up, so older sessions stop working, and every
        reset link sent before is used up, so an old link cannot set the password again."""
        await self._db._run(
            f"UPDATE {ACCOUNTS} SET password_hash = $3, epoch = epoch + 1 WHERE namespace = $1 AND username = $2",
            [self._namespace, name, digest],
        )
        await self._db._run(f"DELETE FROM {RESETS} WHERE namespace = $1 AND username = $2",
                            [self._namespace, name])

    async def _locked(self, name: str) -> bool:
        rows, _ = await self._db._run(
            f"SELECT locked_until FROM {STRIKES} WHERE namespace = $1 AND username = $2",
            [self._namespace, name],
        )
        return bool(rows) and rows[0]["locked_until"] > self._clock()

    async def _strike(self, name: str) -> None:
        """Inside a transaction. Old rows are pruned first, so the table stays bounded.
        The count goes up in one statement, so parallel failures are each counted."""
        now = self._clock()
        await self._db._run(
            f"DELETE FROM {STRIKES} WHERE namespace = $1 AND first_at < $2 AND locked_until <= $3",
            [self._namespace, now - self._window, now],
        )
        # $3 now, $4 the start of the window, $5 the limit, $6 the end of a lock that starts now.
        fresh = "s.first_at < $4::float8"
        count = f"CASE WHEN {fresh} THEN 1 ELSE s.strikes + 1 END"
        await self._db._run(
            f"INSERT INTO {STRIKES} AS s (namespace, username, strikes, first_at, locked_until) "
            "VALUES ($1, $2, 1, $3::float8, CASE WHEN 1 >= $5::int4 THEN $6::float8 ELSE 0 END) "
            "ON CONFLICT (namespace, username) DO UPDATE SET "
            f"strikes = {count}, "
            f"first_at = CASE WHEN {fresh} THEN $3::float8 ELSE s.first_at END, "
            f"locked_until = CASE WHEN {count} >= $5::int4 THEN $6::float8 ELSE s.locked_until END",
            [self._namespace, name, float(now), float(now - self._window), int(self._limit),
             float(now + self._lock)],
        )

    async def _issue(self, name: str) -> str:
        """Inside a transaction. Expired tokens go first, and the oldest goes when the table is full."""
        now = self._clock()
        await self._db._run(f"DELETE FROM {RESETS} WHERE namespace = $1 AND expires < $2", [self._namespace, now])
        rows, _ = await self._db._run(f"SELECT count(*) AS n FROM {RESETS} WHERE namespace = $1", [self._namespace])
        if rows[0]["n"] >= RESET_CAPACITY:
            await self._db._run(
                f"DELETE FROM {RESETS} WHERE namespace = $1 AND token_hash IN "
                f"(SELECT token_hash FROM {RESETS} WHERE namespace = $1 ORDER BY expires LIMIT 1)",
                [self._namespace],
            )
        token = secrets.token_urlsafe(32)
        await self._db._run(
            f"INSERT INTO {RESETS} (namespace, token_hash, username, expires) VALUES ($1, $2, $3, $4)",
            [self._namespace, _digest(token), name, now + self._lifetime],
        )
        return token

    def logout(self) -> str:
        """The header value that clears the session cookie."""
        return self._sessions.clear_cookie()
