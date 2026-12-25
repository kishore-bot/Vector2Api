"""The corners of the login: what a planted bug could do unseen, and the login together with
ETag, a proxy, CORS and rules on rows."""

import json
import time
from types import SimpleNamespace

import pytest

from test_login import PASSWORD, SITE, Root, cookies_of, renew, world
from test_login_second import Device, Es256, add, challenge, codes, enrol, enter, passkeys, two_step
from test_one_orm import target
from vector2 import SIGNED_IN, Access, Caller, Can, Db, Model, Select, cached, command, key, query, rule, unit
from vector2.accounts import passwords
from vector2.core.errors import Forbidden
from vector2.core.unit import ClientAddress
from vector2.data import batch
from vector2.data.cache import _identity
from vector2.login.stored import LoginUser
from vector2.login.webauthn import decode

__all__ = ["target"]


async def test_an_unknown_name_costs_a_hash_too(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        await go.sign_up("ann")
        asked, real = [], passwords.verify_password

        def seen(password, stored):
            asked.append(stored)
            return real(password, stored)

        monkeypatch.setattr(passwords, "verify_password", seen)
        for who in ("ann", "nobody"):
            assert (await go.log_in(who, "not the password")).status == 403
        # The same work: a hash with the same settings, only with another salt.
        assert len(asked) == 2 and asked[0] != asked[1]
        assert asked[0].split("$")[:4] == asked[1].split("$")[:4] and len(asked[0]) == len(asked[1])


async def test_an_old_session_ends_and_tokens_are_never_stored_by_a_browser(target, monkeypatch):
    async with world(target, monkeypatch, refresh="1h") as go:
        await go.sign_up("ann")
        reply = await go.log_in("ann")
        assert dict(reply.headers)["cache-control"] == "no-store"
        go.accounts._clock = lambda: time.time() + 3590
        again = await go.call("SignIn.refresh", renew(reply.json))
        assert again.status == 200 and dict(again.headers)["cache-control"] == "no-store"
        go.accounts._clock = lambda: time.time() + 3700      # it counts from the login, not from the refresh
        assert await go.status("SignIn.refresh", renew(again.json)) == 403


async def test_a_user_who_moved_to_another_tenant_takes_nothing_along(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        ann = (await go.sign_up("ann"))["access_token"]
        made = await go.ok("SignIn.create_key", {"name": "k", "password": PASSWORD}, ann)
        me = await go.ok("SignIn.me", token=made["key"])
        db = go.accounts.db
        await db.update(await db.find(LoginUser, me["id"], fresh=True), tenant=go.other)
        assert await go.status("SignIn.me", token=ann) == 403        # a token of the old tenant
        await go.accounts.api_keys.create(Caller(go.other, me["id"]), SimpleNamespace(name="n", permissions=[], expires_in=0))
        await go.until("SignIn.me", made["key"], 401)                # the key of the old tenant


async def test_two_step_is_confirmed_once_and_a_lock_stops_right_codes(target, monkeypatch):
    async with two_step(target, monkeypatch) as go:
        secret, recovery, now = await enrol(go, "ann")
        now[0] += 30
        token = (await go.call("SignIn.log_in", {"username": f"ann-{go.tenant}", "password": PASSWORD,
                                                 "code": recovery[0]})).json["access_token"]
        good = codes.code_at(secret, now[0] // 30)
        # A second confirm would replace the recovery codes with a stolen access token.
        assert await go.status("TwoStepSignIn.confirm", {"code": good}, token) == 403
        name = f"ann-{go.tenant}"
        row = await go.accounts._by_name(name)
        for _ in range(5):
            with pytest.raises(Forbidden):
                await go.accounts._check_code(name, row, "000000")
        with pytest.raises(Forbidden):          # guesses that passed the password at the same moment
            await go.accounts._check_code(name, row, good)


async def test_a_copied_passkey_and_a_page_in_a_frame_are_refused(target, monkeypatch):
    async with passkeys(target, monkeypatch) as go:
        ann = (await go.sign_up("ann"))["access_token"]
        device = Device(Es256)
        assert (await add(go, ann, device)).status == 200
        assert (await enter(go, device, counter=3)).status == 200
        assert (await enter(go, device, counter=3)).status == 403      # a copy counts on its own
        framed = Device._client

        def cross(self, kind, asked, origin):
            return json.dumps(json.loads(framed(self, kind, asked, origin)) | {"crossOrigin": True}).encode()

        monkeypatch.setattr(Device, "_client", cross)
        body = device.sign_in(await challenge(go), counter=9)
        assert json.loads(decode(body["client_data"]))["crossOrigin"] is True
        assert (await go.call("PasskeySignIn.log_in", body)).status == 403
        monkeypatch.setattr(Device, "_client", framed)
        assert (await enter(go, device, counter=9)).status == 200


@unit
class Kind:
    @query(path="/", allow=SIGNED_IN)
    @cached(ttl="1m")
    async def kind(self) -> str:
        return "key" if batch.request().caller._limited else "user"


async def test_a_key_with_every_permission_of_its_owner_has_its_own_cache(target, monkeypatch):
    async with world(target, monkeypatch, roles=False, units=(Kind,)) as go:
        ann = (await go.sign_up("ann"))["access_token"]
        made = await go.ok("SignIn.create_key", {"name": "k", "password": PASSWORD, "permissions": ["docs:read"]}, ann)
        assert [await go.ok("Kind.kind", token=token) for token in (ann, made["key"], ann)] == ["user", "key", "user"]
    pair = [Caller._with_roles("acme", "ann", ("docs:read",), (), limited) for limited in (False, True)]
    assert len({_identity(SimpleNamespace(public=False, caller=caller)) for caller in pair}) == 2


# The login together with the web features.


class EdgePaper(Model, tenant=True):
    id: int = key()
    tenant_id: str
    owner: str
    title: str


class PaperCan(Can):
    READ = "papers:read"
    WRITE = "papers:write"


class PaperRoot(Root):
    can = PaperCan.READ, PaperCan.WRITE


@rule(PaperCan.READ, PaperCan.WRITE)
class OwnPapers:
    def only(self, user: Caller):
        return EdgePaper.owner == user.user_id


@unit
class Papers:
    db: Db

    @query(path="/", allow=SIGNED_IN)
    async def all(self) -> list[str]:
        return ["free"]

    @query(path="/mine", allow=PaperCan.READ)
    async def mine(self) -> list[EdgePaper]:
        return await self.db.all(Select(EdgePaper))

    @query(path="/{id}", allow=PaperCan.READ)
    async def one(self, paper: EdgePaper) -> EdgePaper:
        return paper

    @command(path="/", allow=PaperCan.WRITE)
    async def add(self, user: Caller, title: str) -> EdgePaper:
        return await self.db.add(EdgePaper(owner=user.user_id, title=title))

    @query(path="/from", public=True)
    def where(self, client: ClientAddress) -> str:
        return client.ip


async def test_cookies_keys_etag_proxy_cors_and_rules_together(target, monkeypatch):
    config = {"etag": {"enabled": True}, "proxy": {"trusted": ["127.0.0.0/8", "::1/128"]},
              "cors": {"origins": [SITE], "credentials": True}}
    monkeypatch.setattr("test_login.Root", PaperRoot)
    monkeypatch.setattr("test_login.Access", lambda **given: Access(rules=[OwnPapers], **given))
    async with world(target, monkeypatch, cookie=True, origins=(SITE,), units=(Papers,), app={"config": config}) as go:
        await go.accounts.db.create_tables(EdgePaper)

        async def send(method, path, data=None, *, cookie="", origin=SITE, **extra):
            headers = [("content-type", "application/json"), ("cookie", cookie), ("origin", origin),
                       *((name.replace("_", "-"), value) for name, value in extra.items())]
            body = b"" if data is None else json.dumps(data).encode()
            return await go.test.request(method, path, headers=headers, body=body, timeout=30)

        async def enter_as(who, tenant):
            made = await send("POST", "/auth/sign-up", {"username": f"{who}-{go.tenant}", "password": PASSWORD,
                                                        "invite": f"invite-{tenant}"})
            assert dict(made.headers)["access-control-allow-credentials"] == "true"
            return {name: line.split(";")[0] for name, line in cookies_of(made).items()}

        ann, eve = await enter_as("ann", go.tenant), await enter_as("eve", go.other)
        ann_in, eve_in = ann["__Host-access"], eve["__Host-access"]
        paper = (await send("POST", "/papers?title=plan", cookie=ann_in)).json
        assert (await send("POST", "/papers?title=x", cookie=ann_in, origin="https://evil.example")).status == 403

        mine = await send("GET", "/papers/mine", cookie=ann_in)
        tag = dict(mine.headers)["etag"]
        assert [row["title"] for row in mine.json] == ["plan"]
        assert "cookie" in dict(mine.headers)["vary"] or any("cookie" in v for n, v in mine.headers if n == "vary")
        same = await send("GET", "/papers/mine", cookie=ann_in, if_none_match=tag)
        assert (same.status, same.body) == (304, b"")
        assert dict(same.headers)["access-control-allow-origin"] == SITE      # else the browser hides the answer
        # The tag of ann tells eve, a stranger and an expired cookie nothing.
        assert (await send("GET", "/papers/mine", cookie=eve_in, if_none_match=tag)).json == []
        assert (await send("GET", "/papers/mine", if_none_match=tag)).status == 401
        assert (await send("GET", "/papers/mine", cookie=ann_in + "x", if_none_match=tag)).status == 401
        assert (await send("GET", f"/papers/{paper['id']}", cookie=eve_in, if_none_match="*")).status == 404
        assert (await send("GET", "/papers/mine", cookie=ann_in, origin="https://evil.example")).status == 403

        # A key: the same row, and nothing after it is removed, also with the right tag.
        made = (await send("POST", "/auth/keys", {"name": "k", "password": PASSWORD, "permissions": ["papers:read"]},
                           cookie=ann_in)).json
        with_key = {"authorization": f"Bearer {made['key']}"}
        found = await send("GET", "/papers/mine", **with_key)
        assert [row["title"] for row in found.json] == ["plan"]
        assert (await send("GET", "/papers/mine", if_none_match=dict(found.headers)["etag"], **with_key)).status == 304
        assert (await send("POST", "/papers?title=x", **with_key)).status == 403
        assert (await send("DELETE", f"/auth/keys/{made['info']['id']}", cookie=ann_in)).status in (200, 204)
        assert (await send("GET", "/papers/mine", if_none_match=dict(found.headers)["etag"], **with_key)).status == 401

        # Two refresh cookies: nobody can say which one counts, so none does.
        twice = f"{eve['__Host-refresh']}; {ann['__Host-refresh']}"
        assert (await send("POST", "/auth/refresh", {}, cookie=twice)).status == 403
        assert (await send("POST", "/auth/refresh", {}, cookie=eve["__Host-refresh"])).status == 200

        assert (await send("GET", "/papers/from", x_forwarded_for="203.0.113.9")).json == "203.0.113.9"
        assert (await send("GET", "/papers/from", x_forwarded_for="1.1.1.1, 203.0.113.9")).json == "203.0.113.9"
