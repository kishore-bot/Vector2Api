"""Two real apps over HTTPS: one is the OAuth server, the other signs people in through it
(`oidc`), takes the tokens of its programs, and signs itself in to it (`http`). Needs
`sqlite`, `login`, `oauth`, `oidc`, `http`, openssl, curl and bash."""

import html
import http.client
import json
import re
import ssl
from urllib.parse import urlencode, urlsplit

import pytest

pytest.importorskip("vector2.login")

from test_login_rotate import cli  # noqa: E402
from test_login_two_apps import Pair  # noqa: E402
from test_oauth import CHALLENGE, SECRET, VERIFIER  # noqa: E402

SERVER = """from vector2 import App, Caller, query, unit


@unit(path="/bills")
class Bills:
    @query(allow="bills:read")
    async def mine(self, caller: Caller) -> list[str]:
        return [caller.tenant, caller.user_id]

    @query(public=True)
    async def up(self) -> bool:
        return True


app = App(Bills)
"""
SHOP = """from vector2 import App, Caller, command, provider, query, unit
from vector2.http import Http


@provider
class Bills(Http):
    entry = "bills"


@unit(path="/shop")
class Shop:
    bills: Bills

    @query()
    async def who(self, caller: Caller) -> list[str]:
        return [caller.tenant, caller.user_id]

    @query(allow="orders:read")
    async def read(self) -> str:
        return "read"

    @command(allow="orders:write")
    async def write(self) -> str:
        return "written"

    @query(public=True)
    async def asked(self) -> list[str]:
        return await self.bills.get("/bills/mine", answer=list[str])


app = App(Shop)
"""


class Apps(Pair):
    def __init__(self, folder):
        super().__init__(folder)
        login, shop = self.login_port, self.trust_port
        text = (self.login / "vector.toml").read_text()
        text = text.replace('"sqlite", "login"', '"sqlite", "login", "oauth"')
        text = text.replace('permissions = ["orders:read"]', 'permissions = ["orders:read", "orders:write"]')
        text += f"""cookie = true
origins = ["https://localhost:{login}"]
[oauth]
login_page = "/login"
[oauth.clients.shop]
redirect = ["https://localhost:{shop}/auth/oidc/callback"]
secret = true
[oauth.clients.phone]
redirect = ["http://127.0.0.1/back"]
permissions = ["orders:read"]
[oauth.clients.worker]
secret = true
tenant = "acme"
permissions = ["bills:read"]
"""
        (self.login / "vector.toml").write_text(text)
        (self.login / "app.py").write_text(SERVER)
        text = (self.trust / "vector.toml").read_text().replace('use = ["oidc"]', 'use = ["oidc", "http"]')
        text += f"""client_id = "shop"
redirect_uri = "https://localhost:{shop}/auth/oidc/callback"
after_login = "/shop/who"
[http.bills]
base = "https://localhost:{login}"
issuer = "https://localhost:{login}"
client_id = "worker"
allow_private_hosts = ["localhost"]
"""
        (self.trust / "vector.toml").write_text(text)
        (self.trust / "app.py").write_text(SHOP)
        for folder, names in ((self.login, ("oauth.shop.secret", "oauth.worker.secret")),
                              (self.trust, ("oidc.client_secret", "http.bills.client_secret", "oidc.cookie_key"))):
            cli(folder, "secrets", "init")
            for name in names:
                cli(folder, "secrets", "set", name, stdin=SECRET)


def ask(method, url, cookies=None, form=None, token=None):
    """One request of a browser: status, the address it goes to, its new cookies and the text."""
    parts, context = urlsplit(url), ssl.create_default_context()
    context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
    connection = http.client.HTTPSConnection(parts.hostname, parts.port, context=context, timeout=30)
    headers = {}
    if cookies:
        headers["cookie"] = "; ".join(f"{name}={value}" for name, value in cookies.items())
    if token:
        headers["authorization"] = f"Bearer {token}"
    if form is not None:
        headers |= {"content-type": "application/x-www-form-urlencoded", "origin": f"https://{parts.netloc}"}
    connection.request(method, f"{parts.path}?{parts.query}" if parts.query else parts.path, form and urlencode(form), headers)
    reply = connection.getresponse()
    new = dict(line.split(";")[0].split("=", 1) for line in reply.headers.get_all("set-cookie") or [])
    return reply.status, reply.headers.get("location"), new, reply.read().decode()


def test_another_app_signs_people_in_and_signs_itself_in(tmp_path, monkeypatch):
    apps = Apps(tmp_path)
    # The `http` module trusts the authorities of the system: here also that of the test.
    monkeypatch.setenv("SSL_CERT_FILE", str(apps.trust / "certs/ca.pem"))
    server, shop = f"https://localhost:{apps.login_port}", f"https://localhost:{apps.trust_port}"
    with apps:
        ann = apps.sign_up()
        me = json.loads(ask("GET", f"{server}/auth/me", token=ann)[3])["id"]

        # Ann opens the shop, is asked by the server, allows it, and is signed in at the shop.
        status, to, jar, text = ask("GET", f"{shop}/auth/oidc/login")
        assert status in (302, 303) and to.startswith(f"{server}/oauth/authorize?"), (status, to, text, (apps.trust / "server.log").read_text())
        status, _, _, page = ask("GET", to, {"__Host-access": ann})
        assert status == 200 and "Allow shop" in page, page
        asked = html.unescape(re.search(r'name="request" value="([^"]+)"', page)[1])
        status, to, _, text = ask("POST", f"{server}/oauth/consent", {"__Host-access": ann}, {"request": asked, "answer": "allow"})
        assert status == 303 and to.startswith(f"{shop}/auth/oidc/callback?"), text
        status, to, session, text = ask("GET", to, jar)
        assert status in (302, 303) and to == "/shop/who", (status, text, (apps.trust / "server.log").read_text()[-3000:])
        status, _, _, text = ask("GET", f"{shop}/shop/who", {name: value for name, value in session.items() if value})
        assert (status, json.loads(text)) == (200, ["acme", me]), text
        assert ask("GET", f"{shop}/shop/who")[0] == 401

        # A program of the server uses the shop, which trusts its tokens: only what Ann allowed.
        back = "http://127.0.0.1:5000/back"
        wanted = {"response_type": "code", "client_id": "phone", "redirect_uri": back, "code_challenge": CHALLENGE,
                  "code_challenge_method": "S256"}
        page = ask("GET", f"{server}/oauth/authorize?{urlencode(wanted)}", {"__Host-access": ann})[3]
        asked = html.unescape(re.search(r'name="request" value="([^"]+)"', page)[1])
        to = ask("POST", f"{server}/oauth/consent", {"__Host-access": ann}, {"request": asked, "answer": "allow"})[1]
        code = re.search("code=([^&]+)", to)[1]
        sent = {"grant_type": "authorization_code", "client_id": "phone", "code": code, "redirect_uri": back, "code_verifier": VERIFIER}
        status, _, _, text = ask("POST", f"{server}/oauth/token", form=sent)
        assert status == 200, text
        phone = json.loads(text)["access_token"]
        assert [ask("GET", f"{shop}/shop/read", token=one)[0] for one in (ann, phone)] == [200, 200]
        assert [ask("POST", f"{shop}/shop/write", token=one)[0] for one in (ann, phone)] == [200, 403]

        # The shop itself asks the server, with its own id and secret.
        status, _, _, text = ask("GET", f"{shop}/shop/asked")
        assert (status, json.loads(text)) == (200, ["acme", "client:worker"]), (text, (apps.trust / "server.log").read_text()[-3000:])
