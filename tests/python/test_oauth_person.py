"""What a program started for a person, and what is kept of it: a job never gets more than
the program had, and the export and the erase of a person hold the programs with access.
Needs `sqlite`, `login`, `roles`, `oauth`, `jobs` and `userdata`, VECTOR2_TEST_ROLES and
VECTOR2_TEST_NOTIFY."""

import asyncio

from vector2 import Caller, _loop, command, query, unit

from conftest import file_app, make_tables
from test_oauth import PASSWORD, SECRET, form, made, may, redeem, refresh, settings, sign_up
from test_login_rotate import cli
from test_oauth import Access, Member, OrderCan
from test_userdata_notify_mail import Me, _databases, _rows
from vector2.jobs import job

RAN: list[tuple[str, list[str]]] = []


@unit(path="/orders")
class Orders:
    @query(path="/who", allow=OrderCan.READ)
    async def who(self, caller: Caller) -> list[str]:
        return [caller.tenant, caller.user_id]

    @command(path="/write", allow=OrderCan.WRITE)
    async def write(self) -> str:
        return "written"

    @job(retries=0)
    async def note(self, caller: Caller) -> None:
        RAN.append((caller.user_id, sorted(name for name in caller.permissions if name.startswith("orders:"))))

    @command(path="/later", allow=OrderCan.READ)
    async def later(self) -> None:
        await self.note.later()


async def test_a_job_of_a_program_or_of_a_key_has_no_more_than_they_had(serving, tmp_path):
    text = settings(tmp_path).replace('"oauth"]', '"oauth", "jobs"]') + '[jobs]\npoll = "100ms"\n'
    await made(tmp_path, text)
    app = file_app(tmp_path, text, Orders, provide=[Access(roles=[Member])])
    await make_tables(app, tmp_path)
    async with serving(app) as (client, _):
        ann = await sign_up(client, "ann")
        me = (await client.call("GET", "/auth/me", None, client.bearer(ann.token))).json["id"]
        phone = (await redeem(client, await ann.code())).json["access_token"]
        nightly = (await form(client, "/oauth/token", grant_type="client_credentials", basic=("nightly", SECRET))).json["access_token"]
        made_key = await client.call("POST", "/auth/keys", {"name": "x", "password": PASSWORD, "permissions": ["orders:read"]},
                                     client.bearer(ann.token))
        assert made_key.status == 200, made_key.text
        for token, who, has in [(ann.token, me, ["orders:read", "orders:write"]), (phone, me, ["orders:read"]),
                                (made_key.json["key"], me, ["orders:read"]), (nightly, "client:nightly", ["orders:read"])]:
            RAN.clear()
            assert (await client.call("POST", "/orders/later", None, client.bearer(token))).status == 200
            async with asyncio.timeout(15):
                while not RAN:
                    await asyncio.sleep(0.05)
            assert RAN == [(who, has)]


@unit(path="/orders")
class Plain:
    @query(path="/who", allow="orders:read")
    async def who(self) -> str:
        return "read"

    @command(path="/write", allow="orders:write")
    async def write(self) -> str:
        return "written"


async def test_the_programs_of_a_person_are_exported_and_erased(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(_loop, "on_open", [*_loop.on_open, _databases])
    text = settings(tmp_path).replace('"roles", "oauth"]', '"oauth", "jobs", "userdata"]') + '[jobs]\npoll = "100ms"\n'
    text = text.replace('permissions = ["member"]', 'permissions = ["orders:read", "userdata:others"]')
    (tmp_path / "vector.toml").write_text(text, encoding="utf-8")
    cli(tmp_path, "secrets", "init")
    for name in ("web", "nightly"):
        cli(tmp_path, "secrets", "set", f"oauth.{name}.secret", stdin=SECRET)
    app = file_app(tmp_path, text, Plain, Me)
    await make_tables(app, tmp_path)
    async with serving(app) as (client, _):
        boss, ann, bob = [await sign_up(client, name) for name in ("boss", "ann", "bob")]
        me = (await client.call("GET", "/auth/me", None, client.bearer(ann.token))).json["id"]
        mine, his = [(await redeem(client, await who.code())).json for who in (ann, bob)]
        assert await may(client, mine["access_token"]) == (200, 403)
        admin = client.bearer(boss.token)
        found = await client.call("GET", f"/person/export/{me}", headers=admin)
        shown = [row for row in found.json if row.startswith("programs with access")]
        assert len(shown) == 1 and '"client":"phone"' in shown[0] and "orders:read" in shown[0], found.text
        assert mine["refresh_token"].split(".")[1] not in found.text and "digest" not in shown[0]
        started = await client.call("POST", f"/person/erase/{me}", headers=admin)
        assert started.status == 200, started.text
        async with asyncio.timeout(20):
            while (await client.call("GET", f"/person/status/{started.json}", headers=admin)).json != "done":
                await asyncio.sleep(0.1)
        file = str(tmp_path / "oauth.db")
        assert _rows(file, f"select count(*) from v2_oauth_grants where user_id = '{me}'") == [(0,)]
        assert _rows(file, f"select count(*) from v2_oauth_codes where user_id = '{me}'") == [(0,)]
        assert (await refresh(client, mine["refresh_token"])).json["error"] == "invalid_grant"
        assert (await refresh(client, his["refresh_token"])).status == 200, "the others keep theirs"
