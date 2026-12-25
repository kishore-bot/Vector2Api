"""The ready login, on every database. The servers are chosen as in test_one_orm.py."""

import asyncio
import base64
import contextlib
import json
import uuid

import pytest

from test_one_orm import target
from vector2 import SIGNED_IN, Access, AccessCan, App, Caller, Can, Role, StartupError, StoredRoles, _native, before, cached, command, query, unit
from vector2.config.secret import Secret
from vector2.config.settings import _test_database
from vector2.core.errors import Conflict, DatabaseError, Forbidden
from vector2.data import batch
from vector2.data.db import DatabaseDown
from vector2.login import ApiKeys, Login, LoginKeys, Membership, SignIn, SignUp, User
from vector2.login.signer import Signer
from vector2.data.select import Select
from vector2.login.stored import MODELS, LoginSession
from vector2.testing import TestApp

__all__ = ["target"]
SITE = "https://shop.example.com"
PASSWORD = "correct horse battery"


class DocCan(Can):
    READ = "docs:read"
    WRITE = "docs:write"


class Reader(Role):
    can = DocCan.READ


class Root(Reader):
    can = AccessCan.MANAGE, DocCan.WRITE


@unit
class Docs:
    @query(path="/", allow=DocCan.READ)
    def read(self, caller: Caller) -> str:
        return caller.tenant

    @command(path="/", allow=DocCan.WRITE)
    async def write(self) -> str:
        return "written"


@unit
class Team:
    access: Access

    @command(path="/roles/{user}/{role}", allow=SIGNED_IN)
    async def give(self, user: str, role: str) -> None:
        await self.access.give(user, role)

    @command(path="/roles/{user}/{role}", method="DELETE", allow=SIGNED_IN)
    async def take(self, user: str, role: str) -> None:
        await self.access.take(user, role)


class Invited(Membership):
    """An invite names the tenant. The first user of a tenant is its admin."""

    access: Access

    async def tenant(self, new: SignUp) -> str:
        if not new.invite.startswith("invite-"):
            raise Forbidden("you need an invite")
        return new.invite.removeprefix("invite-")

    async def joined(self, user: User) -> None:
        with contextlib.suppress(Conflict):
            await self.access.first_admin(user.tenant, user.id, Root)


class Claims(Membership):
    demoted: set[str] = set()

    async def permissions(self, user: User) -> list[str]:
        return [] if user.id in self.demoted else ["docs:read"]


class World:
    def __init__(self, target, *, roles=True, units=(), extra=(), app=None, **login):
        self.tenant, self.other = (f"t{uuid.uuid4().hex[:10]}" for _ in range(2))
        login.setdefault("sign_up", True)
        login.setdefault("api_keys", True)
        if roles:
            units = (Docs, Team, SignIn, *units)
            provide = [*extra, Access(roles=[Reader, Root], stored=StoredRoles(refresh=0.3)), Invited, Login(**login)]
        else:
            units = (Docs, SignIn, *units)
            provide = [*extra, Access(), Claims, Login(tenant=self.tenant, **login)]
        token = _test_database.set(target.settings)
        try:
            self.app = App(*units, provide=provide, **{"config": {}, **(app or {})})
        finally:
            _test_database.reset(token)

    @property
    def accounts(self):
        return self.app._graph.values[self.app._login]

    async def call(self, name, data=None, token=None, **values):
        options = {} if data is None else {"data": data}
        return await self.test.call(name, values, token=token, timeout=30, **options)

    async def ok(self, name, data=None, token=None, **values):
        reply = await self.call(name, data, token, **values)
        assert reply.status in (200, 204), (name, reply.status, reply.body)
        return reply.json if reply.body else None

    async def status(self, name, data=None, token=None, **values):
        return (await self.call(name, data, token, **values)).status

    async def until(self, name, token, wanted, data=None):
        for _ in range(100):
            found = await self.status(name, data, token)
            if found == wanted:
                return
            await asyncio.sleep(0.05)
        raise AssertionError(f"{name} stayed {found}, not {wanted}")

    async def sign_up(self, who, tenant=None):
        name = f"{who}-{self.tenant}"
        return await self.ok("SignIn.sign_up", {"username": name, "password": PASSWORD,
                                                "invite": f"invite-{tenant or self.tenant}"})

    async def log_in(self, who, password=PASSWORD):
        return await self.call("SignIn.log_in", {"username": f"{who}-{self.tenant}", "password": password})


async def tables(target) -> None:
    async with target.open() as db:
        for group in (MODELS, StoredRoles.models):
            # A server keeps its tables between the tests.
            with contextlib.suppress(DatabaseError, Conflict):
                await db.create_tables(*group)


@contextlib.asynccontextmanager
async def world(target, monkeypatch, **options):
    monkeypatch.chdir(target.folder)
    monkeypatch.setattr(ApiKeys, "refresh", 0.3)
    await tables(target)
    made = World(target, **options)
    async with TestApp(made.app) as made.test:
        yield made


def renew(tokens) -> dict:
    return {"refresh_token": tokens["refresh_token"]}


async def test_sign_up_log_in_and_who_am_i(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        ann = await go.sign_up("ann")
        me = await go.ok("SignIn.me", token=ann["access_token"])
        assert (me["tenant"], me["username"]) == (go.tenant, f"ann-{go.tenant}")
        assert await go.ok("Docs.read", token=ann["access_token"]) == go.tenant  # first_admin of the hook
        assert await go.ok("Docs.write", token=ann["access_token"]) == "written"
        bob = await go.sign_up("bob")  # the second user of the tenant gets no role
        assert await go.status("Docs.read", token=bob["access_token"]) == 403
        cid = await go.sign_up("cid", go.other)
        assert await go.ok("Docs.read", token=cid["access_token"]) == go.other
        assert (await go.log_in("ann")).status == 200
        assert await go.status("SignIn.me") == 401


async def test_a_refresh_token_works_once_and_reuse_ends_the_session(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        first = await go.sign_up("ann")
        second = await go.ok("SignIn.refresh", renew(first))
        assert second["refresh_token"] != first["refresh_token"]
        await go.ok("SignIn.me", token=second["access_token"])
        third = await go.ok("SignIn.refresh", renew(second))
        assert await go.status("SignIn.refresh", renew(first)) == 403  # copied
        assert await go.status("SignIn.refresh", renew(third)) == 403  # so the newest ends too
        for bad in ("", "x", "a" * 500, f"{'0' * 32}.nothing"):
            assert await go.status("SignIn.refresh", {"refresh_token": bad}) == 403, bad


async def test_two_refreshes_at_once_do_not_both_win(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        for round_ in range(5):
            tokens = await go.sign_up(f"ann{round_}")
            found = await asyncio.gather(*(go.status("SignIn.refresh", renew(tokens)) for _ in range(4)))
            assert found.count(200) <= 1 and set(found) <= {200, 403}, found


async def test_log_out_log_out_all_and_a_new_password(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        one = await go.sign_up("ann")
        two = (await go.log_in("ann")).json
        await go.ok("SignIn.log_out", renew(one))
        assert await go.status("SignIn.refresh", renew(one)) == 403
        two = await go.ok("SignIn.refresh", renew(two))
        three = (await go.log_in("ann")).json
        await go.ok("SignIn.log_out_all", token=two["access_token"])
        for old in (two, three):
            assert await go.status("SignIn.refresh", renew(old)) == 403
        four = (await go.log_in("ann")).json
        other = (await go.log_in("ann")).json
        change = {"old": "wrong wrong wrong", "new": "another long password"}
        assert await go.status("SignIn.change_password", change, four["access_token"]) == 403
        five = await go.ok("SignIn.change_password", change | {"old": PASSWORD}, four["access_token"])
        assert await go.status("SignIn.refresh", renew(other)) == 403
        await go.ok("SignIn.refresh", renew(five))
        assert (await go.log_in("ann")).status == 403
        assert (await go.log_in("ann", "another long password")).status == 200


async def test_wrong_logins_look_the_same_and_lock(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        await go.sign_up("ann")
        wrong = await go.log_in("ann", "not the password at all")
        unknown = await go.log_in("nobody", "not the password at all")
        assert (wrong.status, wrong.body) == (unknown.status, unknown.body) and wrong.status == 403
        for _ in range(4):
            await go.log_in("ann", "not the password at all")
        locked = await go.log_in("ann")
        assert (locked.status, locked.body) == (403, wrong.body)
        for data, status in (
            ({"username": f"ann-{go.tenant}", "password": PASSWORD, "invite": f"invite-{go.tenant}"}, 409),
            ({"username": f"eve-{go.tenant}", "password": "short", "invite": f"invite-{go.tenant}"}, 400),
            ({"username": f"eve-{go.tenant}", "password": PASSWORD}, 403),  # no invite
            ({"username": "a" * 65, "password": PASSWORD, "invite": "invite-x"}, 400),
            ({"username": f"eve-{go.tenant}", "password": PASSWORD, "invite": "x" * 300}, 400),
        ):
            assert await go.status("SignIn.sign_up", data) == status, data
        assert (await go.log_in("eve")).status == 403  # nothing was stored


async def test_sign_up_can_be_off(target, monkeypatch):
    async with world(target, monkeypatch, roles=False, sign_up=False) as go:
        data = {"username": f"ann-{go.tenant}", "password": PASSWORD}
        assert await go.status("SignIn.sign_up", data) == 403
        await go.accounts.create(go.tenant, data["username"], PASSWORD)  # trusted code still can
        tokens = (await go.log_in("ann")).json
        assert await go.ok("Docs.read", token=tokens["access_token"]) == go.tenant  # from Membership.permissions
        assert await go.status("Docs.write", None, tokens["access_token"]) == 403


def _claims(token):
    part = token.split(".")[1]
    return json.loads(base64.urlsafe_b64decode(part + "=="))


async def test_an_access_token_cannot_be_changed_or_used_late(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        tokens = await go.sign_up("ann")
        good = tokens["access_token"]
        head, _, signature = good.split(".")
        claims = _claims(good) | {"tenant": go.other}
        forged = base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")
        assert await go.status("SignIn.me", token=f"{head}.{forged}.{signature}") == 401
        assert await go.status("SignIn.me", token=f"{head}.{forged}.") == 401
        assert await go.status("SignIn.me", token=tokens["refresh_token"]) == 401
        go.accounts._clock = lambda: 1_000_000
        late = (await go.log_in("ann")).json
        assert await go.status("SignIn.me", token=late["access_token"]) == 401


def test_the_previous_key_still_verifies():
    old, new = (Secret(base64.b64encode(_native.SigningKey.generate()).decode()) for _ in range(2))
    token = Signer(LoginKeys(old), "release", "shop").token(
        user="ann", tenant="acme", permissions=["docs:read"], now=2_000_000_000, seconds=600)
    for keys, known in ((LoginKeys(old), True), (LoginKeys(new, old), True), (LoginKeys(new), False)):
        found = Signer(keys, "release", "shop").verifier().authenticate(token.encode())
        assert (found is not None) == known
    # A token for another app with the same key is not taken.
    assert Signer(LoginKeys(old), "release", "other").verifier().authenticate(token.encode()) is None
    with pytest.raises(StartupError, match="login.key"):
        Signer(LoginKeys(), "release", "shop")
    with pytest.raises(StartupError, match="not a signing key"):
        Signer(LoginKeys(Secret("hello")), "release", "shop")


def test_mistakes_stop_the_app():
    with pytest.raises(StartupError, match="origins"):
        Login(cookie=True)
    with pytest.raises(StartupError, match="not like"):
        Login(cookie=True, origins=("shop.example.com",))
    with pytest.raises(StartupError, match="access"):
        Login(access="forever")
    with pytest.raises(StartupError, match="own login"):
        App(SignIn, config={"database": {"kind": "sqlite", "name": "x.db"}}, provide=[Login()],
            tokens={"a": Caller("acme", "ann")})


async def test_sign_up_needs_a_tenant_decision(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    app = App(SignIn, config={"database": {"kind": "sqlite", "name": "x.db"}}, provide=[Login(sign_up=True)])
    with pytest.raises(StartupError, match="tenant"):
        async with TestApp(app):
            pass


@unit
class Who:
    @query(path="/", allow=SIGNED_IN)
    @cached(ttl="1m")
    async def kind(self) -> str:
        return "key" if batch.request().caller._limited else "user"


def cookies_of(reply) -> dict[str, str]:
    lines = [value for name, value in reply.headers if name == "set-cookie"]
    return {line.partition("=")[0]: line for line in lines}


async def test_login_by_cookie(target, monkeypatch):
    async with world(target, monkeypatch, cookie=True, origins=(SITE,)) as go:
        async def send(method, path, data=None, *, cookie="", origin=None, extra=()):
            headers = [("content-type", "application/json"), *extra]
            if cookie:
                headers.append(("cookie", cookie))
            if origin:
                headers.append(("origin", origin))
            body = b"" if data is None else json.dumps(data).encode()
            return await go.test.request(method, path, headers=headers, body=body, timeout=30)

        account = {"username": f"ann-{go.tenant}", "password": PASSWORD, "invite": f"invite-{go.tenant}"}
        assert (await send("POST", "/auth/sign-up", account, origin="https://evil.example")).status == 403
        reply = await send("POST", "/auth/sign-up", account, origin=SITE)
        assert reply.status == 200 and set(reply.json) == {"expires_in", "access_token", "refresh_token"}
        assert reply.json["access_token"] is None and reply.json["refresh_token"] is None
        made = cookies_of(reply)
        for name, same in (("__Host-access", "Lax"), ("__Host-refresh", "Strict")):
            assert f"; Path=/; " in made[name] and made[name].endswith(f"HttpOnly; Secure; SameSite={same}")
            assert "Domain" not in made[name]
        access = made["__Host-access"].split(";")[0]
        renew_cookie = made["__Host-refresh"].split(";")[0]
        assert (await send("GET", "/auth/me", cookie=access)).status == 200
        assert (await send("GET", "/auth/me", cookie="x=1; " + access)).status == 200
        assert (await send("GET", "/auth/me", cookie=f"{access}; {access}")).status == 401
        # A write needs the Origin of the site.
        assert (await send("GET", "/auth/me", cookie=access, origin="https://evil.example")).status == 403
        for origin in (None, "null", "https://evil.example", SITE + ".evil.example"):
            assert (await send("POST", "/docs", cookie=access, origin=origin)).status == 403, origin
        assert (await send("POST", "/docs", cookie=access, origin=SITE)).status == 200
        # The header wins, also when it is wrong.
        for header in ("Bearer nothing", "Basic eDp5", ""):
            bad = await send("GET", "/auth/me", cookie=access, extra=[("authorization", header)])
            assert bad.status == 401, header
        for origin in (None, "https://evil.example"):
            assert (await send("POST", "/auth/refresh", {}, cookie=renew_cookie, origin=origin)).status == 403
            assert (await send("POST", "/auth/logout", {}, cookie=renew_cookie, origin=origin)).status == 403
        again = await send("POST", "/auth/refresh", {}, cookie=renew_cookie, origin=SITE)
        assert again.status == 200
        renew_cookie = cookies_of(again)["__Host-refresh"].split(";")[0]
        # A token in the body is not read in cookie mode.
        token = renew_cookie.partition("=")[2]
        assert (await send("POST", "/auth/refresh", {"refresh_token": token}, origin=SITE)).status == 403
        out = await send("POST", "/auth/logout", {}, cookie=renew_cookie, origin=SITE)
        assert out.status == 204 and "Max-Age=0" in cookies_of(out)["__Host-access"]
        assert (await send("POST", "/auth/refresh", {}, cookie=renew_cookie, origin=SITE)).status == 403


async def test_an_api_key_does_no_more_than_it_was_given(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        ann = (await go.sign_up("ann"))["access_token"]
        me = await go.ok("SignIn.me", token=ann)
        made = await go.ok("SignIn.create_key", {"password": PASSWORD, "name": "reports", "permissions": ["docs:read"]}, ann)
        key, info = made["key"], made["info"]
        assert key.startswith("vk_") and info["permissions"] == ["docs:read"]
        assert await go.ok("Docs.read", token=key) == go.tenant
        assert await go.status("Docs.write", None, key) == 403  # ann may, the key may not
        assert (await go.ok("SignIn.me", token=key))["permissions"] == ["docs:read"]
        assert await go.status("Team.give", token=key, user=me["id"], role="reader") == 403
        for name, data in (("SignIn.log_out_all", None), ("SignIn.keys", None),
                           ("SignIn.create_key", {"name": "more", "password": PASSWORD}),
                           ("SignIn.change_password", {"old": PASSWORD, "new": "another long password"})):
            assert await go.status(name, data, key) == 403, name
        assert await go.status("SignIn.remove_key", token=key, id=info["id"]) == 403
        assert [row["id"] for row in await go.ok("SignIn.keys", token=ann)] == [info["id"]]
        assert await go.status("Docs.read", token=key + "x") == 401
        assert await go.status("Docs.read", token="vk_" + "a" * 43) == 401
        bob = (await go.sign_up("bob"))["access_token"]
        assert await go.status("SignIn.create_key", {"password": PASSWORD, "name": "no", "permissions": ["docs:read"]}, bob) == 400
        assert await go.status("SignIn.remove_key", token=bob, id=info["id"]) == 404
        assert await go.ok("SignIn.keys", token=bob) == []
        await go.ok("SignIn.remove_key", token=ann, id=info["id"])
        assert await go.status("Docs.read", token=key) == 401


async def test_a_key_loses_what_its_owner_loses(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        ann = (await go.sign_up("ann"))["access_token"]
        bob = (await go.sign_up("bob"))["access_token"]
        user = (await go.ok("SignIn.me", token=bob))["id"]
        await go.ok("Team.give", token=ann, user=user, role="reader")
        await go.until("Docs.read", bob, 200)
        key = (await go.ok("SignIn.create_key", {"password": PASSWORD, "name": "k", "permissions": ["docs:read"]}, bob))["key"]
        await go.ok("Docs.read", token=key)
        await go.ok("Team.take", token=ann, user=user, role="reader")
        await go.until("Docs.read", key, 403)
        await go.until("Docs.read", bob, 403)


async def test_an_expired_key_and_a_database_that_is_down(target, monkeypatch):
    async with world(target, monkeypatch, roles=False) as go:
        await go.sign_up("ann")
        ann = (await go.log_in("ann")).json["access_token"]
        made = await go.ok("SignIn.create_key", {"password": PASSWORD, "name": "k", "permissions": ["docs:read"], "expires_in": "1d"}, ann)
        key = made["key"]
        await go.ok("Docs.read", token=key)
        keys = go.accounts.api_keys
        row = await keys.db.find(MODELS[2], made["info"]["id"], fresh=True)
        await keys.db.update(row, expires=1)
        await keys._changed()
        assert await go.status("Docs.read", token=key) == 401
        key = (await go.ok("SignIn.create_key", {"password": PASSWORD, "name": "two", "permissions": ["docs:read"]}, ann))["key"]
        find = type(keys.db).find

        async def down(self, *args, **options):
            raise DatabaseDown("the database cannot be reached, try again")

        monkeypatch.setattr(type(keys.db), "find", down)
        await go.until("Docs.read", key, 503)
        assert await go.status("Docs.read", token=ann) == 200  # signed tokens need no database
        monkeypatch.setattr(type(keys.db), "find", find)
        await go.until("Docs.read", key, 200)


async def test_a_key_loses_what_the_app_takes_from_its_owner(target, monkeypatch):
    async with world(target, monkeypatch, roles=False) as go:
        await go.sign_up("ann")
        ann = (await go.log_in("ann")).json["access_token"]
        key = (await go.ok("SignIn.create_key", {"password": PASSWORD, "name": "k", "permissions": ["docs:read"]}, ann))["key"]
        await go.ok("Docs.read", token=key)
        Claims.demoted.add((await go.ok("SignIn.me", token=ann))["id"])
        await go.until("Docs.read", key, 403)
        Claims.demoted.clear()
        await go.until("Docs.read", key, 200)


async def test_a_session_that_cannot_be_ended_is_an_error(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        tokens = await go.sign_up("ann")
        kind = type(go.accounts.db)
        delete, left = kind.delete, [100]

        async def busy(self, row):
            if left[0]:
                left[0] -= 1
                raise Conflict("changed at the same moment")
            await delete(self, row)

        monkeypatch.setattr(kind, "delete", busy)
        assert await go.status("SignIn.log_out", renew(tokens)) == 503
        left[0] = 2
        await go.ok("SignIn.log_out", renew(tokens))
        assert left[0] == 0
        assert await go.status("SignIn.refresh", renew(tokens)) == 403


async def test_cookies_with_cors_and_middleware(target, monkeypatch):
    seen = []

    async def note(call) -> None:
        seen.append(call.operation)

    options = {"config": {"cors": {"origins": [SITE], "credentials": True}}, "middleware": [before(note)]}
    async with world(target, monkeypatch, cookie=True, origins=(SITE,), app=options) as go:
        async def send(path, data, cookie=""):
            headers = [("content-type", "application/json"), ("origin", SITE)]
            if cookie:
                headers.append(("cookie", cookie))
            reply = await go.test.request("POST", path, headers=headers, body=json.dumps(data).encode(), timeout=30)
            assert ("access-control-allow-origin", SITE) in reply.headers, (path, reply.status, reply.headers)
            return reply

        account = {"username": f"ann-{go.tenant}", "password": PASSWORD, "invite": f"invite-{go.tenant}"}
        made = cookies_of(await send("/auth/sign-up", account))
        renew_cookie = made["__Host-refresh"].split(";")[0]
        again = await send("/auth/refresh", {}, renew_cookie)
        assert again.status == 200
        renew_cookie = cookies_of(again)["__Host-refresh"].split(";")[0]
        assert (await send("/auth/logout", {}, renew_cookie)).status == 204
        assert (await send("/auth/refresh", {}, renew_cookie)).status == 403
        assert seen == ["SignIn.sign_up", "SignIn.refresh", "SignIn.log_out", "SignIn.refresh"]


async def test_one_broken_owner_does_not_stop_the_other_keys(target, monkeypatch):
    async with world(target, monkeypatch, roles=False) as go:
        keys, users = {}, {}
        for who in ("ann", "bob"):
            await go.sign_up(who)
            token = (await go.log_in(who)).json["access_token"]
            keys[who] = (await go.ok("SignIn.create_key", {"password": PASSWORD, "name": "k", "permissions": ["docs:read"]}, token))["key"]
            users[who] = (await go.ok("SignIn.me", token=token))["id"]
        real = Claims.permissions

        async def broken(self, user):
            if user.id == users["bob"]:
                raise RuntimeError("no")
            return await real(self, user)

        monkeypatch.setattr(Claims, "permissions", broken)
        await go.until("Docs.read", keys["bob"], 401)
        assert await go.status("Docs.read", token=keys["ann"]) == 200


async def test_an_older_read_of_the_keys_cannot_bring_a_removed_one_back(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        token = (await go.sign_up("ann"))["access_token"]
        made = await go.ok("SignIn.create_key", {"password": PASSWORD, "name": "k"}, token)
        keys = go.accounts.api_keys
        real, started, hold = keys._all, asyncio.Event(), asyncio.Event()

        async def slow():
            rows = await real()
            if not started.is_set():
                started.set()
                await hold.wait()
            return rows

        keys._all, keys._number = slow, None
        older = asyncio.create_task(keys._read())
        await started.wait()
        removing = asyncio.create_task(go.ok("SignIn.remove_key", token=token, id=made["info"]["id"]))
        await asyncio.sleep(1)
        hold.set()
        await asyncio.gather(older, removing)
        assert await go.status("SignIn.me", token=made["key"]) == 401


async def test_a_key_stays_a_key_in_a_cached_method_and_in_roles(target, monkeypatch):
    async with world(target, monkeypatch, units=(Who,)) as go:
        ann = (await go.sign_up("ann"))["access_token"]
        key = (await go.ok("SignIn.create_key", {"name": "k", "password": PASSWORD}, ann))["key"]
        assert await go.ok("Who.kind", token=ann) == "user"
        assert await go.ok("Who.kind", token=key) == "key"
    # What the roles add must not widen a caller that was already cut to its key.
    access = Access(roles=[Reader, Root])
    limited = Caller._with_roles("acme", "ann", (), ("reader",), True)
    assert access._caller(limited) is limited


async def test_a_new_key_asks_for_the_password(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        ann = (await go.sign_up("ann"))["access_token"]
        wrong = {"name": "k", "password": "not the password"}
        assert await go.status("SignIn.create_key", {"name": "k"}, ann) == 400
        assert await go.status("SignIn.create_key", wrong, ann) == 403
        assert await go.ok("SignIn.keys", token=ann) == []
        for _ in range(10):
            assert await go.status("SignIn.create_key", wrong, ann) == 403
        assert await go.status("SignIn.create_key", {"name": "k", "password": PASSWORD}, ann) == 403  # locked
        assert await go.ok("SignIn.keys", token=ann) == []


async def test_an_update_reads_nothing_back(target, monkeypatch):
    """A row deleted between a write and a second read came back as None."""
    async with world(target, monkeypatch) as go:
        await go.sign_up("ann")
        db = go.accounts.db
        row = (await db.all(Select(LoginSession).limit(1)))[0]

        async def gone(self, *args, **kwargs):
            return None

        monkeypatch.setattr(type(db), "find", gone)
        assert (await db.update(row, digest="0" * 64)).digest == "0" * 64
