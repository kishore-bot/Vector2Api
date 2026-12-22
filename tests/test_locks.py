"""Leases on real PostgreSQL: one holder at a time, fencing tokens, tenants apart."""

import asyncio

import pytest

from vector2.background.locks import LeaseStore
from vector2.background.schema import check, install
from vector2.config.settings import Config
from vector2.core.errors import Invalid, StartupError
from vector2.data.db import open_db


async def test_check_requires_every_background_table(database):
    async with open_db(Config({"database": database}).database) as db:
        with pytest.raises(StartupError, match="install"):
            await check(db)
        await install(db)
        await check(db)


async def test_only_one_holder_while_the_lease_is_live(database):
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        leases = LeaseStore(db)
        first = await leases.acquire("t1", "nightly", holder="a", seconds=60)
        assert first is not None and first.token == 1
        assert await leases.acquire("t1", "nightly", holder="b", seconds=60) is None
        assert await leases.acquire("t1", "nightly", holder="a", seconds=60) is None


async def test_released_lease_goes_to_next_holder_with_higher_token(database):
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        leases = LeaseStore(db)
        first = await leases.acquire("t1", "nightly", holder="a")
        assert await leases.release(first) is True
        second = await leases.acquire("t1", "nightly", holder="b")
        assert second is not None and second.token == first.token + 1


async def test_stale_token_cannot_renew_after_takeover(database):
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        leases = LeaseStore(db)
        old = await leases.acquire("t1", "leader", holder="a")
        await leases.release(old)
        new = await leases.acquire("t1", "leader", holder="b")
        assert await leases.renew(old) is False
        assert await leases.renew(new) is True


async def test_concurrent_acquires_have_exactly_one_winner(database):
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        leases = LeaseStore(db)
        results = await asyncio.gather(*(
            leases.acquire("t1", "race", holder=f"w{number}", seconds=60) for number in range(8)
        ))
        winners = [lease for lease in results if lease is not None]
        assert len(winners) == 1
        assert (await leases.holder("t1", "race"))["holder"] == winners[0].holder


async def test_leases_are_tenant_scoped(database):
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        leases = LeaseStore(db)
        assert await leases.acquire("t1", "shared", holder="a", seconds=60) is not None
        assert await leases.acquire("t2", "shared", holder="a", seconds=60) is not None


async def test_bad_arguments_are_refused(database):
    async with open_db(Config({"database": database}).database) as db:
        await install(db)
        leases = LeaseStore(db)
        with pytest.raises(Invalid):
            await leases.acquire("", "name")
        with pytest.raises(Invalid):
            await leases.acquire("t1", "name", seconds=0)
