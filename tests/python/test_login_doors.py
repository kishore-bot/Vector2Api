"""With two-step login on, a new API key and a new password ask the code, and
`Accounts.stop_two_step` lets in a person who is locked out. Over HTTPS, on
SQLite, and on PostgreSQL when VECTOR2_TEST_DB_CONFIG holds its `[db]` lines.
Needs `sqlite`, `postgres`, `login`, openssl, curl and bash."""

import base64
import os
import re
import sqlite3
import subprocess

import pytest

from test_login_guide import wait_for
from test_login_passkey import app_code
from test_login_rotate import cli
from test_login_two_apps import PASSWORD, Pair, call, start

pytest.importorskip("vector2.login")

NEXT = "another horse battery"

APP = """from dataclasses import dataclass

from vector2 import App, command, query, unit
from vector2.login import Accounts


@dataclass
class Locked:
    id: str
    tenant: str


@unit(path="/")
class Support:
    accounts: Accounts

    @query(public=True)
    async def up(self) -> bool:
        return True

    # Open for the test only: a real app asks for a permission here.
    @command(path="/unlock", public=True)
    async def unlock(self, body: Locked) -> bool:
        await self.accounts.stop_two_step(body.id, tenant=body.tenant)
        return True

    @command(path="/clear", public=True)
    async def clear(self, body: Locked) -> int:
        return await self.accounts.remove_passkeys(body.id, tenant=body.tenant)


app = App(Support)
"""


class Doors(Pair):
    """The login app of the pair alone, with two-step login and API keys."""

    def __init__(self, folder, database: str):
        def change(text):
            if database:
                sqlite = 'kind = "sqlite"\nname = "accounts.db"'
                assert sqlite in text
                text = text.replace(sqlite, database).replace('"sqlite", "login"', '"postgres", "login"')
                assert database in text and '"postgres", "login"' in text
            return text.replace("[login]\n", "[login]\ntotp = true\napi_keys = true\n")

        super().__init__(folder, change)
        (self.login / "app.py").write_text(APP, encoding="utf-8")

    def __enter__(self):
        cli(self.login, "secrets", "init")
        cli(self.login, "secrets", "set", "login.data", stdin=base64.b64encode(os.urandom(32)).decode())
        server, self.log = start(self.login, self.login_port)
        self.servers.append(server)
        wait_for(self.login_port, server, self.log)
        return self

    def post(self, path, token=None, body=None):
        return call("POST", f"https://localhost:{self.login_port}{path}", token, body)


def psql(sql: str) -> None:
    command = ["psql", os.environ["VECTOR2_TEST_DB"], "-v", "ON_ERROR_STOP=1", "-qc", sql]
    subprocess.run(command, check=True, capture_output=True, timeout=60)


@pytest.fixture(params=["sqlite", "postgres"])
def database(request):
    """The `[db]` lines for PostgreSQL, "" for the SQLite of the page."""
    if request.param == "sqlite":
        yield ""
        return
    lines = os.environ.get("VECTOR2_TEST_DB_CONFIG")
    if not lines:
        pytest.skip("needs VECTOR2_TEST_DB_CONFIG and VECTOR2_TEST_DB")
    # One of its own: the shared one holds the revisions of other apps.
    name = f"v2_doors_{os.urandom(6).hex()}_test"
    psql(f"CREATE DATABASE {name}")
    try:
        yield re.sub(r'(?m)^name = ".*"$', f'name = "{name}"', lines)
    finally:
        psql(f"DROP DATABASE {name} WITH (FORCE)")


def test_removing_a_key_asks_a_recent_login(tmp_path):
    with Doors(tmp_path, "") as app:
        url = f"https://localhost:{app.login_port}"
        account = {"username": f"old-{os.urandom(6).hex()}", "password": PASSWORD}
        status, first = app.post("/auth/sign-up", body=account)
        assert status == 200, first
        key = {"name": "script", "password": PASSWORD}
        made = [app.post("/auth/keys", first["access_token"], key)[1] for _ in range(3)]
        # Ten minutes later: the session lives on, the login is old.
        with sqlite3.connect(app.login / "accounts.db", timeout=20) as database:
            assert database.execute("UPDATE v2_sessions SET authenticated = authenticated - 600").rowcount > 0
        status, old = app.post("/auth/refresh", body={"refresh_token": first["refresh_token"]})
        assert status == 200, old
        for path in (f"/auth/keys?id={made[0]['info']['id']}", "/auth/keys/all"):
            for token in (old["access_token"], made[0]["key"]):
                status, body = call("DELETE", url + path, token)
                assert status == 401 and "insufficient_user_authentication" in body["error"]["message"], (path, body)
            assert call("DELETE", url + path)[0] == 401
        status, keys = call("GET", url + "/auth/keys", old["access_token"])
        assert status == 200 and len(keys) == 3, keys
        status, new = app.post("/auth/login", body=account)
        assert status == 200, new
        assert call("DELETE", f"{url}/auth/keys?id={made[0]['info']['id']}", new["access_token"])[0] == 204
        status, removed = call("DELETE", f"{url}/auth/keys/all", new["access_token"])
        assert status == 200 and removed == {"removed": 2}, removed


def turn_on(app, token) -> list[str]:
    status, new = app.post("/auth/totp", token, {"password": PASSWORD})
    assert status == 200, new
    status, codes = app.post("/auth/totp/confirm", token, {"code": app_code(new["secret"])})
    assert status == 200, codes
    return codes


def test_keys_and_the_password_ask_the_code_and_an_admin_unlocks(tmp_path, database, monkeypatch):
    # Without it only warnings are written.
    monkeypatch.setenv("VECTOR2_DEV_LOG", "json-info")
    with Doors(tmp_path, database) as app:
        name = f"doors-{os.urandom(6).hex()}"
        status, made = app.post("/auth/sign-up", body={"username": name, "password": PASSWORD})
        assert status == 200, made
        token = made["access_token"]
        _, me = call("GET", f"https://localhost:{app.login_port}/auth/me", token)
        codes = turn_on(app, token)

        key = {"name": "script", "password": PASSWORD}
        status, body = app.post("/auth/keys", token, key)
        assert status == 403 and "`code`" in body["error"]["message"], body
        assert app.post("/auth/keys", token, {**key, "code": "000000x"})[0] == 403
        status, body = app.post("/auth/keys", token, {**key, "code": codes[0]})
        assert status == 200 and body["key"].startswith("vk_"), body
        assert app.post("/auth/keys", token, {**key, "code": codes[0]})[0] == 403, "the code again"

        change = {"old": PASSWORD, "new": NEXT}
        status, body = app.post("/auth/password", token, change)
        assert status == 403 and "`code`" in body["error"]["message"], body
        assert app.post("/auth/password", token, {**change, "code": codes[0]})[0] == 403
        status, changed = app.post("/auth/password", token, {**change, "code": codes[1]})
        assert status == 200 and changed["api_keys"] == 1, changed

        assert app.post("/unlock", body={"id": me["id"], "tenant": "other"})[0] == 404
        assert app.post("/clear", body={"id": me["id"], "tenant": "other"})[0] == 404
        login = {"username": name, "password": NEXT}
        assert app.post("/auth/login", body=login)[0] == 403, "still locked"
        status, body = app.post("/unlock", body={"id": me["id"], "tenant": "acme"})
        assert status == 200, body
        refresh = {"refresh_token": changed["refresh_token"]}
        assert app.post("/auth/refresh", body=refresh)[0] == 403, "the session ended"
        status, again = app.post("/auth/login", body=login)
        assert status == 200, again

        # Another way in that an admin takes away: here there is none, the sessions end.
        assert app.post("/clear", body={"id": me["id"], "tenant": "acme"}) == (200, 0)
        assert app.post("/auth/refresh", body={"refresh_token": again["refresh_token"]})[0] == 403
        status, again = app.post("/auth/login", body=login)
        assert status == 200, again

        # The person can turn it on and off again: nothing of the old one stays.
        token = again["access_token"]
        status, new = app.post("/auth/totp", token, {"password": NEXT})
        assert status == 200 and (new["api_keys"], new["passkeys"]) == (1, 0), new
        status, codes = app.post("/auth/totp/confirm", token, {"code": app_code(new["secret"])})
        assert status == 200, codes
        assert app.post("/auth/totp/off", token, {"password": NEXT, "code": codes[0]})[0] == 204

        # No mail is set up: the log names the account by its id only.
        log = app.log.read_text()
        assert f"Two-step login was switched off for the account {me['id']}; no mail was sent" in log, log
        assert f"Two-step login was switched on for the account {me['id']}; no mail was sent" in log, log
        assert f"An administrator switched two-step login off and logged out every device for the account {me['id']}" in log
        assert name not in log
