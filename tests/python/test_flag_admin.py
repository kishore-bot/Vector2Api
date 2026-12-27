"""Feature flag routes against an installed flags, DB, and SQLite wheel set."""

import asyncio
from pathlib import Path

import pytest
import vector2
from conftest import make_tables
from vector2 import App, Caller, StartupError, query, unit

root = Path(vector2.__file__).parent
if any(not (root / module / "module.toml").is_file() for module in ("db", "flags", "sqlite")):
    pytest.skip("install flags, db, and sqlite wheels", allow_module_level=True)

from vector2.flags import age, flags  # noqa: E402


@flags
class Features:
    search: bool = False


@unit
class Shop:
    features: Features

    @query
    def enabled(self) -> bool:
        return self.features.search

    @query
    def snapshot_age(self) -> float:
        return age()


AUTH = {
    "admin": Caller("tenant-a", "member-a", ("flags:manage",)),
    "reader": Caller("tenant-a", "member-b"),
    "other": Caller("tenant-b", "member-b"),
}


def config(folder, more=""):
    return (
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite", "flags"]\n'
        f'[db]\nkind = "sqlite"\nname = "{folder.as_posix()}/flags.db"\n'
        f'[flags]\nnamespace = "flag_test"\nrefresh_ms = 100\n{more}'
    )


async def make(folder):
    settings = config(folder)
    await make_tables(App(Shop, config=settings, tokens=AUTH), folder)
    return App(Shop, config=settings, tokens=AUTH)


async def next_value(client, token, wanted):
    async with asyncio.timeout(5):
        while True:
            reply = await client.call("GET", "/shop/enabled", headers=client.bearer(token))
            assert reply.status == 200
            if reply.json is wanted:
                return
            await asyncio.sleep(0.02)


async def test_flag_admin_checks_permission_and_keeps_tenants_separate(serving, tmp_path):
    async with serving(await make(tmp_path)) as (client, _):
        payload = {"name": "search", "value": True}
        assert (await client.call("POST", "/flags", payload)).status == 401
        assert (await client.call("POST", "/flags", payload, client.bearer("reader"))).status == 403
        assert (await client.call("POST", "/flags", payload, client.bearer("admin"))).status == 204
        await next_value(client, "reader", True)
        await next_value(client, "other", False)

        specific = {"name": "search", "user": "member-b", "value": False}
        assert (await client.call("POST", "/flags", specific, client.bearer("admin"))).status == 204
        await next_value(client, "reader", False)
        await next_value(client, "admin", True)

        specific["value"] = None
        assert (await client.call("POST", "/flags", specific, client.bearer("admin"))).status == 204
        await next_value(client, "reader", True)
        seen = await client.call("GET", "/shop/snapshot-age", headers=client.bearer("admin"))
        assert seen.status == 200
        assert seen.json >= 0


async def test_an_unknown_flag_stops_startup(serving, tmp_path):
    await make(tmp_path)
    app = App(Shop, config=config(tmp_path, "old_search = true\n"), tokens=AUTH)
    with pytest.raises(StartupError, match="old_search"):
        async with serving(app):
            pass
