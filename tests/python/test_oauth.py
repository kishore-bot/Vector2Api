"""The app as an OAuth 2.0 server, over HTTPS with a real database: the whole way of a
program to its tokens, what such a token may do, and the known attacks. Needs the modules
`sqlite`, `login`, `roles` and `oauth` installed and VECTOR2_TEST_ROLES set; the flows that
can race also run on PostgreSQL with VECTOR2_TEST_DB."""

import asyncio
import base64
import hashlib
import html
import importlib.util
import json
import os
import re
from pathlib import Path
from urllib.parse import parse_qs, quote, urlencode, urlsplit

import pytest

if not os.environ.get("VECTOR2_TEST_ROLES"):
    pytest.skip("VECTOR2_TEST_ROLES is not set", allow_module_level=True)

from vector2 import Caller, StartupError, _loop, command, query, unit  # noqa: E402
from vector2.roles import Access, Can, Role  # noqa: E402
from conftest import TCP, file_app, make_tables, own_database  # noqa: E402
from test_login_rotate import cli  # noqa: E402
from test_security_roles import Migrate  # noqa: E402

PASSWORD = "correct horse battery"
ISSUER = "https://login.example"
BACK = "https://shop.example/callback"
HERE = "http://127.0.0.1:{}/callback"
SECRET = base64.b64encode(b"s" * 32).decode()
VERIFIER = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
CHALLENGE = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
DEVICE = "urn:ietf:params:oauth:grant-type:device_code"


class OrderCan(Can):
    READ = "orders:read"
    WRITE = "orders:write"


class Member(Role):
    can = OrderCan.READ, OrderCan.WRITE


@unit
class Orders:
    @query(path="/who", allow=OrderCan.READ)
    async def who(self, caller: Caller) -> list[str]:
        return [caller.tenant, caller.user_id]

    @command(path="/write", allow=OrderCan.WRITE)
    async def write(self) -> str:
        return "written"


CLIENTS = """
[oauth]
login_page = "/login"
device = true
[oauth.clients.phone]
redirect = ["https://shop.example/callback", "http://127.0.0.1/callback"]
permissions = ["orders:read", "orders:write"]
[oauth.clients.other]
redirect = ["https://other.example/callback"]
permissions = ["orders:read"]
[oauth.clients.web]
redirect = ["https://web.example/callback"]
permissions = ["orders:read"]
secret = true
[oauth.clients.nightly]
secret = true
tenant = "acme"
permissions = ["orders:read"]
[oauth.clients.tv]
permissions = ["orders:read"]
"""
COOKIE = 'cookie = true\norigins = ["https://shop.example"]\n'
LOGIN = f"""[login]
sign_up = true
cookie = true
origins = ["https://shop.example"]
api_keys = true
issuer = "{ISSUER}"
tenant = "acme"
permissions = ["member"]
"""


def settings(folder, database=None, login=LOGIN, clients=CLIENTS) -> str:
    kind = "postgres" if database else "sqlite"
    lines = database or f'[db]\nkind = "sqlite"\nname = "{(folder / "oauth.db").as_posix()}"\n'
    lines = lines if lines.startswith("[db]") else "[db]\n" + lines
    return f'{TCP}[modules]\nuse = ["db", "{kind}", "login", "roles", "oauth"]\n{lines}\n{login}{clients}'


async def made(folder, config):
    """The app with its secrets and its tables."""
    (folder / "vector.toml").write_text(config, encoding="utf-8")
    cli(folder, "secrets", "init")
    for name in ("web", "nightly"):
        if f"oauth.clients.{name}]" in config:
            cli(folder, "secrets", "set", f"oauth.{name}.secret", stdin=SECRET)
    app = file_app(folder, config, Orders, provide=[Access(roles=[Member])])
    if 'kind = "sqlite"' in config:
        await make_tables(app, folder)
    else:
        await _loop._command(app, Migrate(), str(folder), "dev")
    return app


class Browser:
    """A person in a browser: the cookie of the login, and the `Origin` that it sends."""

    def __init__(self, client, token=None):
        self.client, self.token = client, token
        self.origin = f"https://127.0.0.1:{client.port}"

    async def get(self, path):
        return await self.client.call("GET", path, None, self.cookie())

    def cookie(self):
        return {"cookie": f"__Host-access={self.token}"} if self.token else {}

    async def post(self, path, form, origin=None):
        headers = {**self.cookie(), "origin": origin or self.origin, "content-type": "application/x-www-form-urlencoded"}
        return await self.client.call("POST", path, urlencode(form), headers)

    async def ask(self, **change):
        """The question of the server, for the client `phone` unless `change` says else."""
        return await self.get("/oauth/authorize?" + wish(**change))

    async def allow(self, **change):
        page = await self.ask(**change)
        assert page.status == 200, page.text
        return await self.post("/oauth/consent", {"request": hidden(page), "answer": "allow"})

    async def code(self, **change):
        return answer(await self.allow(**change))["code"]


def wish(**change) -> str:
    asked = {"response_type": "code", "client_id": "phone", "redirect_uri": BACK, "scope": "orders:read", "state": "s t&1",
             "code_challenge": CHALLENGE, "code_challenge_method": "S256", **change}
    return urlencode([(name, value) for name, value in asked.items() if value is not None])


def hidden(page) -> str:
    return html.unescape(re.search(r'name="request" value="([^"]+)"', page.text)[1])


def answer(reply) -> dict[str, str]:
    """What the client gets in the address."""
    assert reply.status == 303, (reply.status, reply.text)
    return {name: values[0] for name, values in parse_qs(urlsplit(reply.headers["location"]).query).items()}


async def sign_up(client, name) -> Browser:
    reply = await client.call("POST", "/auth/sign-up", {"username": name, "password": PASSWORD})
    assert reply.status == 200, reply.text
    return Browser(client, reply.json["access_token"])


async def form(client, path, basic=None, **values):
    headers = {"content-type": "application/x-www-form-urlencoded"}
    if basic:
        pair = ":".join(quote(one, safe="") for one in basic)
        headers["authorization"] = "Basic " + base64.b64encode(pair.encode()).decode()
    return await client.call("POST", path, urlencode({k: v for k, v in values.items() if v is not None}), headers)


async def redeem(client, code, **change):
    sent = {"grant_type": "authorization_code", "client_id": "phone", "code": code, "redirect_uri": BACK, "code_verifier": VERIFIER}
    return await form(client, "/oauth/token", **{**sent, **change})


async def refresh(client, token, name="phone", **change):
    return await form(client, "/oauth/token", grant_type="refresh_token", client_id=name, refresh_token=token, **change)


async def may(client, token) -> tuple[int, int]:
    """Reading and writing with this token."""
    read = await client.call("GET", "/orders/who", None, client.bearer(token))
    write = await client.call("POST", "/orders/write", None, client.bearer(token))
    return read.status, write.status


async def ended(client, *tokens):
    """These tokens stop. The engine may keep its last answer for 5 seconds."""
    async with asyncio.timeout(9):
        while {await may(client, token) for token in tokens} != {(401, 401)}:
            await asyncio.sleep(0.2)


def claims(token) -> dict:
    part = token.split(".")[1]
    return json.loads(base64.urlsafe_b64decode(part + "=" * (-len(part) % 4)))


@pytest.fixture(params=["sqlite", "postgres"])
def database(request):
    """None for SQLite, or the lines of a new PostgreSQL database."""
    if request.param == "sqlite":
        return None
    lines = own_database(f"v2_oauth_{os.urandom(3).hex()}_test")[1]
    return lines or pytest.skip("VECTOR2_TEST_DB is not set")


async def test_a_program_gets_only_what_the_person_allowed(serving, tmp_path, database):
    app = await made(tmp_path, settings(tmp_path, database))
    async with serving(app) as (client, _):
        ann = await sign_up(client, f"ann-{os.urandom(4).hex()}")
        me = (await client.call("GET", "/auth/me", None, client.bearer(ann.token))).json
        assert await may(client, ann.token) == (200, 200), "the role gives her both"

        page = await ann.ask(scope="orders:read openid", nonce="n-1")
        assert page.status == 200 and "Allow phone" in page.text and "shop.example" in page.text
        assert "orders:read" in page.text and "orders:write" not in page.text
        back = await ann.post("/oauth/consent", {"request": hidden(page), "answer": "allow"})
        said = answer(back)
        assert back.headers["location"].startswith(BACK + "?")
        assert (said["state"], said["iss"]) == ("s t&1", ISSUER)

        reply = await redeem(client, said["code"])
        assert reply.status == 200, reply.text
        got = reply.json
        assert (got["token_type"], got["scope"], got["expires_in"]) == ("Bearer", "orders:read openid", 900)
        assert reply.headers["cache-control"] == "no-store"
        assert await may(client, got["access_token"]) == (200, 403), "the role would give more, the cap does not"
        inside = claims(got["access_token"])
        assert (inside["client_id"], inside["permissions"], inside["sub"]) == ("phone", [], me["id"])
        person = claims(got["id_token"])
        assert (person["aud"], person["nonce"], person["sub"], person["iss"]) == ("phone", "n-1", me["id"], ISSUER)
        assert await may(client, got["id_token"]) == (401, 401), "an ID token opens nothing"

        # The account belongs to the person, not to the program.
        for path, body in [("/auth/password", {"old": PASSWORD, "new": "another horse battery"}), ("/auth/logout-all", None),
                           ("/auth/keys", {"name": "x", "password": PASSWORD})]:
            refused = await client.call("POST", path, body, client.bearer(got["access_token"]))
            assert refused.status == 403, (path, refused.text)
        thief = Browser(client, got["access_token"])
        assert (await thief.ask()).status == 403, "a program cannot allow a program"
        crossed = await client.call("POST", "/auth/refresh", {"refresh_token": got["refresh_token"]})
        assert crossed.status == 403, "not a session of the person"

        # The next pair, less if asked for, never more.
        next_one = await refresh(client, got["refresh_token"])
        assert next_one.status == 200 and await may(client, next_one.json["access_token"]) == (200, 403)
        wide = await refresh(client, next_one.json["refresh_token"], scope="orders:read orders:write")
        assert (wide.status, wide.json["error"]) == (400, "invalid_scope")
        less = await refresh(client, next_one.json["refresh_token"], scope="openid")
        assert less.json["scope"] == "openid" and await may(client, less.json["access_token"]) == (403, 403)
        # A token that comes again ends everything that came from it.
        again = await refresh(client, got["refresh_token"])
        assert (again.status, again.json["error"]) == (400, "invalid_grant")
        assert (await refresh(client, less.json["refresh_token"])).json["error"] == "invalid_grant"
        await ended(client, got["access_token"], next_one.json["access_token"])
        assert await may(client, ann.token) == (200, 200), "her own session goes on"


async def test_nothing_goes_to_an_address_that_is_not_known(serving, tmp_path):
    app = await made(tmp_path, settings(tmp_path))
    async with serving(app) as (client, _):
        ann = await sign_up(client, "ann")
        evil = "https://evil.example/"
        for query_text in [
            wish(client_id="nobody"), wish(client_id=None), wish(client_id="nightly"), wish(redirect_uri=None),
            wish(redirect_uri=evil), wish(redirect_uri=BACK + "/"), wish(redirect_uri=BACK + "?x=1"),
            wish(redirect_uri="https://other.example/callback"), wish(redirect_uri="http://127.0.0.1.evil.example/callback"),
            wish(redirect_uri=evil, response_type="token"), wish(redirect_uri=evil, prompt="none"),
            wish() + "&redirect_uri=" + quote(evil, safe=""), wish() + "&client_id=other", "a=%ff",
        ]:
            for who in (ann, Browser(client)):
                reply = await who.get("/oauth/authorize?" + query_text)
                assert reply.status == 400 and "location" not in reply.headers, query_text
                assert "evil.example" not in reply.text
        # A program on the computer of the person takes the port that is free.
        local = HERE.format(49152)
        said = answer(await ann.allow(redirect_uri=local))
        assert (await redeem(client, said["code"], redirect_uri=local)).status == 200


async def test_other_faults_go_to_the_client_with_the_name_of_the_server(serving, tmp_path):
    app = await made(tmp_path, settings(tmp_path))
    async with serving(app) as (client, _):
        ann = await sign_up(client, "ann")
        for change, error in [
            ({"response_type": "token"}, "unsupported_response_type"), ({"response_type": None}, "unsupported_response_type"),
            ({"code_challenge": None}, "invalid_request"), ({"code_challenge_method": "plain"}, "invalid_request"),
            ({"code_challenge_method": None}, "invalid_request"), ({"code_challenge": "short"}, "invalid_request"),
            ({"scope": "admin"}, "invalid_scope"), ({"scope": "orders:read admin"}, "invalid_scope"),
            ({"resource": "https://elsewhere.example/"}, "invalid_target"), ({"resource": ISSUER + ".evil.example"}, "invalid_target"),
            ({"request": "x"}, "request_not_supported"), ({"response_mode": "fragment"}, "invalid_request"),
            ({"prompt": "none"}, "consent_required"), ({"max_age": "x"}, "invalid_request"),
        ]:
            reply = await ann.ask(**change)
            said = answer(reply)
            assert reply.headers["location"].startswith(BACK + "?"), change
            assert (said["error"], said["state"], said["iss"]) == (error, "s t&1", ISSUER), (change, said)
            assert "code" not in said
        said = answer(await ann.get("/oauth/authorize?" + wish() + "&scope=orders:write"))
        assert said["error"] == "invalid_request", "twice"
        assert answer(await Browser(client).ask(prompt="none"))["error"] == "login_required"
        assert (await ann.ask(resource=ISSUER + "/mcp")).status == 200


async def test_a_person_signs_in_first_and_comes_back(serving, tmp_path):
    app = await made(tmp_path, settings(tmp_path))
    async with serving(app) as (client, _):
        reply = await Browser(client).ask()
        target = urlsplit(reply.headers["location"])
        assert (reply.status, target.scheme, target.netloc, target.path) == (303, "", "", "/login")
        way = parse_qs(target.query)["return_to"][0]
        assert way == "/oauth/authorize?" + wish()
        ann = await sign_up(client, "ann")
        assert (await ann.get(way)).status == 200
        # A login of just now counts as new; one that is older does not.
        assert (await ann.ask(prompt="login")).status == 200
        assert (await ann.ask(max_age="100")).status == 200
        await asyncio.sleep(1.1)
        old = await ann.ask(max_age="0")
        assert old.status == 303 and parse_qs(urlsplit(old.headers["location"]).query)["prompt"] == ["login"]
        assert answer(await ann.ask(max_age="0", prompt="none"))["error"] == "login_required"


async def test_only_the_person_answers_and_only_once(serving, tmp_path):
    app = await made(tmp_path, settings(tmp_path))
    async with serving(app) as (client, _):
        ann, bob = await sign_up(client, "ann"), await sign_up(client, "bob")
        page = await ann.ask()
        policy = page.headers["content-security-policy"]
        assert "frame-ancestors 'none'" in policy and "form-action" not in policy and "script" not in policy
        assert page.headers["x-frame-options"] == "DENY" and page.headers["cache-control"] == "no-store"
        style = re.search("<style>(.*?)</style>", page.text, re.DOTALL)[1]
        assert f"'sha256-{base64.b64encode(hashlib.sha256(style.encode()).digest()).decode()}'" in policy
        yes = {"request": hidden(page), "answer": "allow"}
        # Another website, another person, nobody, and a page that was not asked for.
        foreign = await ann.post("/oauth/consent", yes, origin="https://evil.example")
        assert foreign.status in (400, 403) and "location" not in foreign.headers
        for who, sent in [(bob, yes), (Browser(client), yes), (ann, {"answer": "allow"}), (ann, {**yes, "request": "x"})]:
            reply = await who.post("/oauth/consent", sent)
            assert reply.status == 400 and "location" not in reply.headers
        assert "code" in answer(await ann.post("/oauth/consent", yes))
        assert (await ann.post("/oauth/consent", yes)).status == 400, "once"
        said = answer(await ann.post("/oauth/consent", {"request": hidden(await ann.ask()), "answer": "deny"}))
        assert (said["error"], said["iss"]) == ("access_denied", ISSUER) and "code" not in said
        # Everything but `allow` is a no.
        said = answer(await ann.post("/oauth/consent", {"request": hidden(await ann.ask()), "answer": "yes"}))
        assert said["error"] == "access_denied"


async def test_a_code_fits_one_client_one_address_and_one_proof_and_works_once(serving, tmp_path, database):
    app = await made(tmp_path, settings(tmp_path, database))
    async with serving(app) as (client, _):
        ann = await sign_up(client, f"ann-{os.urandom(4).hex()}")
        for change in [
            {"client_id": "other"}, {"redirect_uri": "http://127.0.0.1/callback"}, {"redirect_uri": None},
            {"code_verifier": VERIFIER[:-1] + "l"}, {"code_verifier": CHALLENGE},
        ]:
            code = await ann.code()
            wrong = await redeem(client, code, **change)
            assert (wrong.status, wrong.json["error"]) == (400, "invalid_grant"), (change, wrong.text)
            assert (await redeem(client, code)).json["error"] == "invalid_grant", "no second guess"
        # Twice: one of the two is a thief, so the first tokens end too.
        code = await ann.code()
        first = (await redeem(client, code)).json
        assert await may(client, first["access_token"]) == (200, 403)
        assert (await redeem(client, code)).json["error"] == "invalid_grant"
        await ended(client, first["access_token"])
        assert (await refresh(client, first["refresh_token"])).json["error"] == "invalid_grant"
        # Many at the same moment: never two that live.
        for _ in range(3):
            code = await ann.code()
            all_of_them = await asyncio.gather(*(redeem(client, code) for _ in range(12)))
            good = [reply.json for reply in all_of_them if reply.status == 200]
            assert len(good) <= 1 and {reply.status for reply in all_of_them} <= {200, 400}
            for one in good:
                assert (await refresh(client, one["refresh_token"])).json["error"] == "invalid_grant"
        # One refresh token at the same moment: the thief and the owner both stop.
        grant = (await redeem(client, await ann.code())).json
        both = await asyncio.gather(*(refresh(client, grant["refresh_token"]) for _ in range(8)))
        good = [reply.json for reply in both if reply.status == 200]
        assert len(good) <= 1
        for one in good:
            assert (await refresh(client, one["refresh_token"])).json["error"] == "invalid_grant"


async def test_a_client_with_a_secret_must_prove_it(serving, tmp_path):
    app = await made(tmp_path, settings(tmp_path))
    async with serving(app) as (client, _):
        ann = await sign_up(client, "ann")
        web = {"client_id": "web", "redirect_uri": "https://web.example/callback"}
        for good in ({"basic": ("web", SECRET), "client_id": None}, {"client_secret": SECRET}):
            code = await ann.code(**web)
            assert (await redeem(client, code, **{**web, **good})).status == 200
        for bad in ({}, {"client_secret": "x"}, {"basic": ("web", "x")}, {"basic": ("nobody", SECRET), "client_id": None},
                    {"basic": ("phone", ""), "client_id": "web"}):
            reply = await redeem(client, "x", **{**web, **bad})
            assert (reply.status, reply.json["error"]) == (401, "invalid_client"), (bad, reply.text)
            assert reply.headers["www-authenticate"].startswith("Basic")
        both = await redeem(client, "x", **web, basic=("web", SECRET), client_secret=SECRET)
        assert both.json["error"] == "invalid_request"


async def test_a_program_without_a_person_acts_for_itself(serving, tmp_path):
    app = await made(tmp_path, settings(tmp_path))
    async with serving(app) as (client, _):
        async def ask(**change):
            return await form(client, "/oauth/token", **{"grant_type": "client_credentials", "basic": ("nightly", SECRET), **change})

        got = await ask()
        assert got.status == 200 and "refresh_token" not in got.json and "id_token" not in got.json, got.text
        who = await client.call("GET", "/orders/who", None, client.bearer(got.json["access_token"]))
        assert who.json == ["acme", "client:nightly"]
        assert await may(client, got.json["access_token"]) == (200, 403)
        for change, error in [
            ({"scope": "orders:write"}, "invalid_scope"), ({"scope": "openid"}, "invalid_scope"), ({"basic": ("nightly", "x")}, "invalid_client"),
            ({"grant_type": "authorization_code"}, "unauthorized_client"), ({"grant_type": "password"}, "unsupported_grant_type"),
            ({"grant_type": None}, "invalid_request"), ({"basic": None, "client_id": "phone"}, "unauthorized_client"),
            ({"resource": "https://elsewhere.example"}, "invalid_target"),
        ]:
            assert (await ask(**change)).json["error"] == error, change
        broken = await client.call("POST", "/oauth/token", {"grant_type": "client_credentials"})
        assert (broken.status, broken.json["error"]) == (400, "invalid_request"), "JSON is no form"


async def test_a_device_waits_for_the_one_person_who_has_its_code(serving, tmp_path):
    app = await made(tmp_path, settings(tmp_path))
    async with serving(app) as (client, _):
        ann, eve = await sign_up(client, "ann"), await sign_up(client, "eve")

        async def start():
            reply = await form(client, "/oauth/device_authorization", client_id="tv", scope="orders:read")
            assert reply.status == 200, reply.text
            assert reply.json["verification_uri"] == ISSUER + "/oauth/device"
            return reply.json

        async def poll(device, name="tv"):
            return await form(client, "/oauth/token", grant_type=DEVICE, client_id=name, device_code=device["device_code"])

        device = await start()
        assert (await poll(device)).json["error"] == "authorization_pending"
        assert (await poll(device)).json["error"] == "slow_down"
        assert (await poll(device, "phone")).json["error"] == "unauthorized_client"
        asked = await Browser(client).get("/oauth/device?user_code=" + device["user_code"])
        assert asked.status == 303 and asked.headers["location"].startswith("/login?return_to=%2Foauth%2Fdevice")
        assert device["user_code"] in (await ann.get("/oauth/device?user_code=" + device["user_code"])).text
        assert (await ann.post("/oauth/device", {"user_code": "BCDF-GHJK"})).status == 400
        page = await ann.post("/oauth/device", {"user_code": device["user_code"].lower().replace("-", " ")})
        assert page.status == 200 and "did you start this yourself" in page.text
        assert (await eve.post("/oauth/device", {"user_code": device["user_code"]})).status == 400, "Ann has it"
        assert (await eve.post("/oauth/consent", {"request": hidden(page), "answer": "allow"})).status == 400
        done = await ann.post("/oauth/consent", {"request": hidden(page), "answer": "allow"})
        assert done.status == 200 and "location" not in done.headers and "Go back to your device" in done.text
        both = await asyncio.gather(poll(device), poll(device), poll(device))
        good = [reply.json for reply in both if reply.status == 200]
        assert len(good) == 1 and await may(client, good[0]["access_token"]) == (200, 403)
        assert (await refresh(client, good[0]["refresh_token"], "tv")).status == 200

        device = await start()
        page = await ann.post("/oauth/device", {"user_code": device["user_code"]})
        assert "Refused" in (await ann.post("/oauth/consent", {"request": hidden(page), "answer": "deny"})).text
        assert (await poll(device)).json["error"] == "access_denied"
        assert (await form(client, "/oauth/device_authorization", client_id="phone")).json["error"] == "unauthorized_client"


async def test_what_the_person_ends_is_over_for_the_program(serving, tmp_path):
    app = await made(tmp_path, settings(tmp_path))
    async with serving(app) as (client, _):
        ann = await sign_up(client, "ann")
        one, two = [(await redeem(client, await ann.code())).json for _ in range(2)]
        # The program gives its access back. Another client cannot, and a made-up token is no fault.
        for name, token, status in [("other", one["refresh_token"], 200), ("phone", "x.y", 200), ("phone", one["refresh_token"][:-1], 200)]:
            assert (await form(client, "/oauth/revoke", client_id=name, token=token)).status == status
        assert await may(client, one["access_token"]) == (200, 403)
        refused = await form(client, "/oauth/revoke", client_id="phone", token=one["access_token"])
        assert refused.json["error"] == "unsupported_token_type"
        assert (await form(client, "/oauth/revoke", client_id="phone", token=one["refresh_token"])).status == 200
        await ended(client, one["access_token"])
        assert await may(client, two["access_token"]) == (200, 403)
        # Codes, questions and tokens of before end with "log out everywhere".
        code, page = await ann.code(), await ann.ask()
        out = await client.call("POST", "/auth/logout-all", None, client.bearer(ann.token))
        assert out.status in (200, 204), out.text
        await ended(client, two["access_token"])
        assert (await refresh(client, two["refresh_token"])).json["error"] == "invalid_grant"
        assert (await redeem(client, code)).json["error"] == "invalid_grant"
        again = (await client.call("POST", "/auth/login", {"username": "ann", "password": PASSWORD})).json["access_token"]
        late = await Browser(client, again).post("/oauth/consent", {"request": hidden(page), "answer": "allow"})
        assert answer(late)["error"] == "access_denied"


async def test_the_description_of_the_server_is_true(serving, tmp_path):
    app = await made(tmp_path, settings(tmp_path))
    async with serving(app) as (client, _):
        pages = [(await client.call("GET", f"/.well-known/{name}")).json for name in ("oauth-authorization-server", "openid-configuration")]
        assert pages[0] == pages[1]
        said = pages[0]
        assert said["issuer"] == ISSUER and said["code_challenge_methods_supported"] == ["S256"]
        assert said["response_types_supported"] == ["code"] and said["authorization_response_iss_parameter_supported"] is True
        assert said["scopes_supported"] == ["openid", "orders:read", "orders:write"]
        for name in [name for name in said if name.endswith("_endpoint")] + ["jwks_uri"]:
            path = said[name].removeprefix(ISSUER)
            reply = await client.call("GET" if name in ("jwks_uri", "authorization_endpoint") else "POST", path)
            assert path.startswith("/") and reply.status in (200, 400), (name, reply.status)
        for origin in ("https://evil.example", "https://shop.example"):
            reply = await client.call("GET", "/oauth/authorize?" + wish(), None, {"origin": origin})
            assert "access-control-allow-origin" not in reply.headers


@pytest.mark.parametrize(("old", "new", "word"), [
    (f'issuer = "{ISSUER}"\n', "", "[login] issuer"),
    (COOKIE, "", "[login] cookie = true"),
    ("[oauth.clients.other]", "[oauth.clients.vector2]", "name of [login] name"),
    ('login_page = "/login"\n', "", "login_page"),
    ('tenant = "acme"\npermissions = ["orders:read"]\n[oauth.clients.tv]', 'permissions = ["orders:read"]\n[oauth.clients.tv]', None),
    ("https://shop.example/callback", "http://shop.example/callback", "[oauth.clients.phone] redirect must be https"),
])
async def test_a_setting_that_opens_a_door_stops_the_start(serving, tmp_path, old, new, word):
    text = settings(tmp_path)
    assert old in text
    try:
        app = await made(tmp_path, text.replace(old, new, 1))
        async with serving(app):
            assert word is None, "it started"
    except StartupError as error:
        assert word is not None and word in str(error), str(error)


async def test_a_permission_taken_from_a_client_is_gone_for_old_grants_too(serving, tmp_path):
    before = settings(tmp_path)
    cut = before.replace('permissions = ["orders:read", "orders:write"]', 'permissions = ["orders:read"]', 1)
    assert cut != before
    async with serving(await made(tmp_path, before)) as (client, _):
        ann = await sign_up(client, "ann")
        both = (await redeem(client, await ann.code(scope="orders:read orders:write"))).json
        write = (await redeem(client, await ann.code(scope="orders:write"))).json
        assert await may(client, both["access_token"]) == (200, 200)
    app = file_app(tmp_path, cut, Orders, provide=[Access(roles=[Member])])
    async with serving(app) as (client, _):
        wide = await refresh(client, both["refresh_token"], scope="orders:write")
        assert wide.json["error"] == "invalid_scope"
        now = await refresh(client, both["refresh_token"])
        assert now.json["scope"] == "orders:read" and await may(client, now.json["access_token"]) == (200, 403), now.text
        assert (await refresh(client, write["refresh_token"])).json["error"] == "invalid_grant", "nothing is left of it"


async def test_the_guide_starts_as_it_is_written(serving, tmp_path):
    page = (Path(__file__).resolve().parents[2] / "docs" / "oauth.md").read_text(encoding="utf-8")
    config = re.search(r"```toml\n(\[server\].*?)```", page, re.DOTALL)[1]
    (tmp_path / "vector.toml").write_text(config, encoding="utf-8")
    cli(tmp_path, "secrets", "init")
    for name in re.findall(r"vector2 secrets set (\S+) --flavor dev", page):
        cli(tmp_path, "secrets", "set", name, stdin=SECRET)
    code = re.search(r"```python\n(.*?)```", page, re.DOTALL)[1]
    (tmp_path / "app.py").write_text(code, encoding="utf-8")
    spec = importlib.util.spec_from_file_location("oauth_guide_app", tmp_path / "app.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    await make_tables(module.app, tmp_path)
    async with serving(module.app) as (client, _):
        ann = await sign_up(client, "ann")
        got = await redeem(client, await ann.code())
        assert got.status == 200, got.text
        mine = await client.call("GET", "/orders/mine", None, client.bearer(got.json["access_token"]))
        assert mine.status == 200 and mine.json[0] == "acme"
        said = await form(client, "/oauth/token", grant_type="client_credentials", basic=("nightly", SECRET))
        assert said.status == 200, said.text
