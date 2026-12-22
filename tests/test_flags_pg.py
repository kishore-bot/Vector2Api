"""Flag overrides in PostgreSQL: user and tenant overrides, percent values, namespaces, and
row-level security for a role that is not the owner."""

import pytest

from vector2.config.flags import Flags, PgFlagStore, install_overrides
from vector2.config.settings import Config
from vector2.core.errors import Invalid
from vector2.data.db import open_db

DEFAULTS = {"new_search": True, "beta_checkout": 0}


def _db(database):
    return open_db(Config({"database": database}).database)


async def test_tenant_and_user_overrides_win_in_that_order(database):
    events = []
    async with _db(database) as db:
        await install_overrides(db)
        flags = Flags(DEFAULTS, store=PgFlagStore(db, namespace="shop"), on_change=events.append)
        assert await flags.acheck("new_search", tenant="t1") is True
        await flags.aset("new_search", "tenant", "t1", False, actor="ops")
        assert await flags.acheck("new_search", tenant="t1") is False
        assert await flags.acheck("new_search", tenant="t2") is True
        await flags.aset("new_search", "user", "u1", True, actor="ops")
        assert await flags.acheck("new_search", user_id="u1", tenant="t1") is True
        await flags.aclear("new_search", "user", "u1", actor="ops")
        assert await flags.acheck("new_search", user_id="u1", tenant="t1") is False
    assert [event["action"] for event in events] == ["flag.set", "flag.set", "flag.clear"]


async def test_percent_overrides_are_kept_and_read_back(database):
    async with _db(database) as db:
        await install_overrides(db)
        flags = Flags(DEFAULTS, store=PgFlagStore(db, namespace="shop"))
        await flags.aset("beta_checkout", "tenant", "t3", 100, actor="ops")
        assert await flags.acheck("beta_checkout", user_id="x", tenant="t3") is True
        await flags.aset("beta_checkout", "tenant", "t3", 0, actor="ops")
        assert await flags.acheck("beta_checkout", user_id="x", tenant="t3") is False


async def test_a_bad_override_is_refused_before_it_is_stored(database):
    async with _db(database) as db:
        await install_overrides(db)
        flags = Flags(DEFAULTS, store=PgFlagStore(db, namespace="shop"))
        with pytest.raises(Invalid):
            await flags.aset("beta_checkout", "tenant", "t3", 101, actor="ops")
        with pytest.raises(Invalid):
            await flags.aset("no_such_flag", "tenant", "t3", True, actor="ops")


async def test_namespaces_do_not_share_overrides(database):
    async with _db(database) as db:
        await install_overrides(db)
        await Flags(DEFAULTS, store=PgFlagStore(db, namespace="shop")).aset(
            "new_search", "tenant", "t1", False, actor="ops")
        other = Flags(DEFAULTS, store=PgFlagStore(db, namespace="other"))
        assert await other.acheck("new_search", tenant="t1") is True


async def test_row_level_security_hides_other_namespaces_from_a_plain_role(database):
    async with _db(database) as db:
        await install_overrides(db)
        shop = PgFlagStore(db, namespace="shop")
        await Flags(DEFAULTS, store=shop).aset("new_search", "tenant", "t1", False, actor="ops")
        await Flags(DEFAULTS, store=PgFlagStore(db, namespace="other")).aset(
            "new_search", "tenant", "t1", True, actor="ops")
        await db._run("DROP ROLE IF EXISTS flags_runtime", [])
        await db._run("CREATE ROLE flags_runtime NOLOGIN", [])
        await db._run("GRANT USAGE ON SCHEMA vector2_flags TO flags_runtime", [])
        await db._run("GRANT SELECT, INSERT, UPDATE, DELETE ON vector2_flags.overrides TO flags_runtime", [])
        async with db.transaction():
            await db._run("SET LOCAL ROLE flags_runtime", [])
            await shop._bind()
            rows, _ = await db._run("SELECT namespace, value FROM vector2_flags.overrides", [])
    assert rows == [{"namespace": "shop", "value": "false"}]


def test_the_memory_check_refuses_an_async_store():
    flags = Flags(DEFAULTS, store=PgFlagStore(None, namespace="shop"))
    with pytest.raises(Invalid, match="acheck"):
        flags.check("new_search")
