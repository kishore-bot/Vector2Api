"""Accounts in PostgreSQL: login, lockout, single-use reset links, sign-out on password change,
and namespaces kept apart by row-level security for a role that is not the owner."""

import asyncio

import pytest

from vector2.accounts.pg import PgAccounts, install_accounts
from vector2.config.settings import Config
from vector2.core.errors import Conflict, Forbidden
from vector2.data.db import open_db
from vector2.web.sessions import Sessions

KEY = b"k" * 32
GOOD = "correct horse battery"
NEW = "a new long passphrase"
NAME = "member-1@example.test"
FAILED = "The username or password is wrong, or the account is locked. Try again later."


class Clock:
    def __init__(self, now=1_000_000.0):
        self.now = now

    def __call__(self):
        return self.now


def _accounts(db, clock, namespace="shop"):
    return PgAccounts(db, Sessions(KEY, clock=clock), namespace=namespace, limit=3, window=60, lock=60,
                      lifetime=600, clock=clock)


def _db(database):
    return open_db(Config({"database": database}).database)


async def test_register_login_and_session_user(database):
    clock = Clock()
    async with _db(database) as db:
        await install_accounts(db)
        accounts = _accounts(db, clock)
        await accounts.register(NAME, GOOD)
        with pytest.raises(Conflict):
            await accounts.register(NAME, GOOD)
        token = await accounts.login(NAME, GOOD)
        assert await accounts.session_user(token) == NAME


async def test_wrong_and_unknown_logins_give_the_same_answer(database):
    clock = Clock()
    async with _db(database) as db:
        await install_accounts(db)
        accounts = _accounts(db, clock)
        await accounts.register(NAME, GOOD)
        with pytest.raises(Forbidden) as wrong:
            await accounts.login(NAME, "not the password")
        with pytest.raises(Forbidden) as unknown:
            await accounts.login("nobody@example.test", GOOD)
    assert str(wrong.value) == str(unknown.value) == FAILED


async def test_failures_lock_the_account_even_for_the_right_password(database):
    clock = Clock()
    async with _db(database) as db:
        await install_accounts(db)
        accounts = _accounts(db, clock)
        await accounts.register(NAME, GOOD)
        for _ in range(3):
            with pytest.raises(Forbidden):
                await accounts.login(NAME, "wrong")
        with pytest.raises(Forbidden):
            await accounts.login(NAME, GOOD)
        clock.now += 61
        assert await accounts.session_user(await accounts.login(NAME, GOOD)) == NAME


async def test_a_reset_link_works_once(database):
    clock = Clock()
    async with _db(database) as db:
        await install_accounts(db)
        accounts = _accounts(db, clock)
        await accounts.register(NAME, GOOD)
        token = await accounts.request_reset(NAME)
        assert token is not None
        assert await accounts.request_reset("nobody@example.test") is None
        await accounts.reset_password(token, NEW)
        with pytest.raises(Forbidden):
            await accounts.reset_password(token, "another long passphrase")
        assert await accounts.session_user(await accounts.login(NAME, NEW)) == NAME


async def test_a_password_change_signs_out_older_sessions(database):
    clock = Clock()
    async with _db(database) as db:
        await install_accounts(db)
        accounts = _accounts(db, clock)
        await accounts.register(NAME, GOOD)
        old = await accounts.login(NAME, GOOD)
        await accounts.change_password(NAME, GOOD, NEW)
        assert await accounts.session_user(old) is None
        assert await accounts.session_user(await accounts.login(NAME, NEW)) == NAME


async def test_namespaces_do_not_share_accounts(database):
    clock = Clock()
    async with _db(database) as db:
        await install_accounts(db)
        await _accounts(db, clock, "shop").register(NAME, GOOD)
        with pytest.raises(Forbidden):
            await _accounts(db, clock, "other").login(NAME, GOOD)


async def test_row_level_security_hides_other_namespaces_from_a_plain_role(database):
    clock = Clock()
    async with _db(database) as db:
        await install_accounts(db)
        await _accounts(db, clock, "shop").register(NAME, GOOD)
        await _accounts(db, clock, "other").register("other@example.test", GOOD)
        await db._run("DROP ROLE IF EXISTS auth_runtime", [])
        await db._run("CREATE ROLE auth_runtime NOLOGIN", [])
        await db._run("GRANT USAGE ON SCHEMA vector2_auth TO auth_runtime", [])
        await db._run("GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA vector2_auth TO auth_runtime", [])
        async with db.transaction():
            await db._run("SET LOCAL ROLE auth_runtime", [])
            await _accounts(db, clock, "shop")._bind()
            rows, _ = await db._run("SELECT username FROM vector2_auth.accounts", [])
    assert rows == [{"username": NAME}]


async def test_a_new_password_ends_every_older_reset_link(database):
    clock = Clock()
    async with _db(database) as db:
        await install_accounts(db)
        accounts = _accounts(db, clock)
        await accounts.register(NAME, GOOD)
        first = await accounts.request_reset(NAME)
        second = await accounts.request_reset(NAME)
        await accounts.reset_password(second, NEW)
        with pytest.raises(Forbidden):
            await accounts.reset_password(first, "an attacker's passphrase")
        late = await accounts.request_reset(NAME)
        await accounts.change_password(NAME, NEW, GOOD)
        with pytest.raises(Forbidden):
            await accounts.reset_password(late, "an attacker's passphrase")
        assert await accounts.session_user(await accounts.login(NAME, GOOD)) == NAME


async def test_parallel_wrong_logins_are_all_counted(database):
    # Each failure is one more strike, even when many arrive at the same time.
    clock = Clock()
    async with _db(database) as db:
        await install_accounts(db)
        accounts = _accounts(db, clock)
        await accounts.register(NAME, GOOD)

        async def wrong():
            with pytest.raises(Forbidden):
                await accounts.login(NAME, "wrong")

        await asyncio.gather(*(wrong() for _ in range(6)))
        async with db.transaction():
            await accounts._bind()
            rows, _ = await db._run("SELECT strikes FROM vector2_auth.strikes", [])
        # The limit is 3. Attempts that start after the lock add no strike.
        assert len(rows) == 1 and rows[0]["strikes"] >= 3
        with pytest.raises(Forbidden):
            await accounts.login(NAME, GOOD)


async def test_password_change_failures_count_toward_the_lockout(database):
    clock = Clock()
    async with _db(database) as db:
        await install_accounts(db)
        accounts = _accounts(db, clock)
        await accounts.register(NAME, GOOD)
        for _ in range(3):
            with pytest.raises(Forbidden):
                await accounts.change_password(NAME, "a wrong old password", NEW)
        with pytest.raises(Forbidden):
            await accounts.change_password(NAME, GOOD, NEW)
        with pytest.raises(Forbidden):
            await accounts.login(NAME, GOOD)
