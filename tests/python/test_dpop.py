"""DPoP (RFC 9449) with a real server: bound tokens of the module `login`, a
stolen token in the hands of another client, one proof on two workers, and the
nonce. Needs `sqlite`, `login` and `testing`."""

import asyncio
import os
import re
import shutil
import signal
import subprocess
import sys
from pathlib import Path

import pytest

from conftest import Client, file_app, make_tables
from test_login_guide import free_port, wait_for

pytest.importorskip("vector2.login")
testing = pytest.importorskip("vector2.testing")

from vector2.errors import StartupError  # noqa: E402

PASSWORD = "correct horse battery"
PUBLIC = "https://api.test"
ORDERS = """from vector2 import App, query, unit


@unit
class Orders:
    @query(allow="orders:read")
    async def mine(self) -> str:
        return "mine"

    @query(public=True)
    async def up(self) -> bool:
        return True


app = App(Orders)
"""


def config(folder, dpop: str, server: str = "", security: str = "") -> str:
    return f"""[server]
http_tcp = true
{server}
[modules]
use = ["db", "sqlite", "login"]

[db]
kind = "sqlite"
name = "{(folder / 'shop.db').as_posix()}"

[security]
dpop_origins = ["{PUBLIC}"]
{security}
[cors]
origins = ["https://shop.test"]

[login]
sign_up = true
tenant = "acme"
permissions = ["orders:read"]
api_keys = true
cookie = true
origins = ["https://shop.test"]
dpop = "{dpop}"
"""


async def made(folder, text: str):
    (folder / "shop_app.py").write_text(ORDERS, encoding="utf-8")
    namespace: dict = {}
    exec(ORDERS.replace("app = App(Orders)\n", ""), namespace)
    app = file_app(folder, text, namespace["Orders"])
    await make_tables(app, folder)
    return app


def proof(key, method: str, path: str, **more) -> dict:
    return {"dpop": key.proof(method, PUBLIC + path.split("?")[0], **more)}


def with_token(key, token: str, method: str, path: str, **more) -> dict:
    return {"authorization": f"DPoP {token}", **proof(key, method, path, token=token, **more)}


async def sign_up(client: Client, key, name: str = "ann") -> dict:
    headers = proof(key, "POST", "/auth/sign-up") if key else {}
    answer = await client.call("POST", "/auth/sign-up", {"username": name, "password": PASSWORD}, headers)
    assert answer.status == 200, answer.text
    return answer.json


def refused(answer, code: str) -> None:
    assert answer.status == 401, answer.text
    challenge = answer.headers["www-authenticate"]
    assert challenge.startswith("DPoP ") and f'error="{code}"' in challenge and 'algs="ES256"' in challenge, challenge


async def test_a_stolen_token_is_of_no_use(tmp_path, serving):
    app = await made(tmp_path, config(tmp_path, "optional"))
    owner, thief = testing.DpopKey(), testing.DpopKey()
    async with serving(app) as (client, _):
        tokens = await sign_up(client, owner)
        assert tokens["token_type"] == "DPoP"
        token = tokens["access_token"]
        mine = "/orders/mine"

        async def call(headers, path=mine, method="GET"):
            return await client.call(method, path, None, headers)

        good = with_token(owner, token, "GET", mine)
        assert (await call(good)).status == 200
        refused(await call(good), "invalid_dpop_proof")  # the same proof again
        assert (await call(with_token(owner, token, "GET", mine))).status == 200
        refused(await call(client.bearer(token)), "invalid_token")
        refused(await call({**client.bearer(token), **proof(owner, "GET", mine, token=token)}), "invalid_token")
        refused(await call({"cookie": f"__Host-access={token}", "origin": "https://shop.test"}), "invalid_token")
        refused(await call({"authorization": f"DPoP {token}"}), "invalid_dpop_proof")
        refused(await call(with_token(thief, token, "GET", mine)), "invalid_token")
        refused(await call(with_token(owner, token, "POST", mine)), "invalid_dpop_proof")
        refused(await call(with_token(owner, token, "GET", "/orders/up")), "invalid_dpop_proof")
        refused(await call({"authorization": f"DPoP {token}", **proof(owner, "GET", mine)}), "invalid_dpop_proof")
        refused(await call({"authorization": f"DPoP {token}", **proof(owner, "GET", mine, token="other")}),
                "invalid_dpop_proof")
        for seconds in (-90, 90):
            refused(await call(with_token(owner, token, "GET", mine, seconds=seconds)), "invalid_dpop_proof")
        assert (await call(with_token(owner, token, "GET", mine, seconds=-45))).status == 200
        # The query is not part of htu.
        assert (await call(with_token(owner, token, "GET", "/auth/me"), "/auth/me?x=1")).status == 200

        # A public route reads no token, so it gives nothing to who holds one. The
        # routes of the module check the same as those of the app.
        assert (await call(client.bearer(token), "/orders/up")).status == 200
        refused(await call(client.bearer(token), "/auth/me"), "invalid_token")
        assert (await call(with_token(owner, token, "GET", "/auth/me"), "/auth/me")).status == 200
        challenge = (await call({})).headers["www-authenticate"]
        assert challenge == 'Bearer, DPoP algs="ES256"', challenge

        # The session is bound too: a thief can neither refresh it nor end it.
        body = {"refresh_token": tokens["refresh_token"]}
        for headers in ({}, proof(thief, "POST", "/auth/refresh")):
            answer = await client.call("POST", "/auth/refresh", body, headers)
            assert answer.status == 400 and answer.error == "invalid_dpop_proof", answer.text
            answer = await client.call("POST", "/auth/logout", body, headers)
            assert answer.status == 400, answer.text
        headers = proof(owner, "POST", "/auth/refresh")
        again = await client.call("POST", "/auth/refresh", body, headers)
        assert again.status == 200 and again.json["token_type"] == "DPoP", again.text
        broken = await client.call("POST", "/auth/refresh", body, headers)  # the same proof
        assert broken.status == 400 and broken.json["error"] == "invalid_dpop_proof", broken.text

        # Without a proof tokens stay bearer tokens, and are not taken as bound ones.
        plain = await sign_up(client, None, "ben")
        assert "token_type" not in plain
        assert (await call(client.bearer(plain["access_token"]))).status == 200
        refused(await call(with_token(owner, plain["access_token"], "GET", mine)), "invalid_token")


async def test_required_gives_and_takes_only_bound_tokens(tmp_path, serving):
    app = await made(tmp_path, config(tmp_path, "required"))
    key = testing.DpopKey()
    async with serving(app) as (client, _):
        account = {"username": "ann", "password": PASSWORD}
        answer = await client.call("POST", "/auth/sign-up", account)
        assert answer.status == 400 and answer.error == "invalid_dpop_proof", answer.text
        token = (await sign_up(client, key))["access_token"]
        assert (await client.call("GET", "/orders/mine", None, with_token(key, token, "GET", "/orders/mine"))).status == 200
        # A browser keeps its cookies; their token does not count in a header.
        web = await client.call("POST", "/auth/login", account, {"origin": "https://shop.test"})
        assert web.status == 200, web.text
        headers = {"origin": "https://shop.test", "content-type": "application/json"}
        conn = client.open("POST", "/auth/login", account, headers)
        response = await asyncio.to_thread(conn.getresponse)
        cookie = next(value for name, value in response.getheaders()
                      if name.lower() == "set-cookie" and value.startswith("__Host-access="))
        conn.close()
        stolen = cookie.split(";")[0].removeprefix("__Host-access=")
        assert (await client.call("GET", "/orders/mine", None, {"cookie": f"__Host-access={stolen}"})).status == 200
        refused(await client.call("GET", "/orders/mine", None, client.bearer(stolen)), "invalid_token")


async def test_the_nonce_of_the_server_is_asked_for(tmp_path, serving):
    app = await made(tmp_path, config(tmp_path, "optional", security="dpop_nonce = true"))
    key = testing.DpopKey()
    async with serving(app) as (client, _):
        account = {"username": "ann", "password": PASSWORD}
        path = "/auth/sign-up"
        answer = await client.call("POST", path, account, proof(key, "POST", path))
        assert answer.status == 400 and answer.json["error"] == "use_dpop_nonce", answer.text
        nonce = answer.headers["dpop-nonce"]
        # The clock of the client is an hour wrong: the nonce counts, not iat.
        answer = await client.call("POST", path, account, proof(key, "POST", path, nonce=nonce, seconds=-3600))
        assert answer.status == 200, answer.text
        token = answer.json["access_token"]
        answer = await client.call("GET", "/orders/mine", None, with_token(key, token, "GET", "/orders/mine"))
        refused(answer, "use_dpop_nonce")
        headers = with_token(key, token, "GET", "/orders/mine", nonce=answer.headers["dpop-nonce"])
        assert (await client.call("GET", "/orders/mine", None, headers)).status == 200
        headers = with_token(key, token, "GET", "/orders/mine", nonce="made-up")
        refused(await client.call("GET", "/orders/mine", None, headers), "use_dpop_nonce")


async def test_off_reads_no_proof(tmp_path, serving):
    app = await made(tmp_path, config(tmp_path, "off"))
    key = testing.DpopKey()
    async with serving(app) as (client, _):
        tokens = await sign_up(client, key)
        assert "token_type" not in tokens
        token = tokens["access_token"]
        assert (await client.call("GET", "/orders/mine", None, client.bearer(token))).status == 200
        answer = await client.call("GET", "/orders/mine", None, with_token(key, token, "GET", "/orders/mine"))
        assert answer.status == 401 and answer.headers["www-authenticate"] == "Bearer"


@pytest.mark.skipif(sys.platform != "linux", reason="several workers need Linux")
@pytest.mark.skipif(shutil.which("openssl") is None, reason="needs openssl")
async def test_two_workers_take_one_proof_once(tmp_path):
    port = free_port()
    text = config(tmp_path, "optional", server=f"port = {port}\nworkers = 2")
    await made(tmp_path, text.replace("workers = 2", "workers = 1"))
    (tmp_path / "vector.toml").write_text(text, encoding="utf-8")
    # One key for both workers: with a key of its own each would refuse the tokens of the
    # other one, and no proof would ever come to both.
    made_key = "openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -outform DER | base64 -w0"
    secret = subprocess.run(made_key, shell=True, capture_output=True, text=True, check=True).stdout
    for words, given in ((["init"], None), (["set", "login.key"], secret)):
        subprocess.run([sys.executable, "-m", "vector2", "secrets", *words], cwd=tmp_path, input=given,
                       capture_output=True, text=True, timeout=60, check=True)
    (tmp_path / "app.py").write_text(ORDERS + "\nif __name__ == \"__main__\":\n    app.run()\n", encoding="utf-8")
    log = tmp_path / "server.log"
    with log.open("w") as out:
        server = subprocess.Popen([sys.executable, "app.py"], cwd=tmp_path, stdout=out,
                                  stderr=subprocess.STDOUT, start_new_session=True)
    try:
        await asyncio.to_thread(wait_for, port, server, log)
        await asyncio.sleep(1)
        client, key = Client(port), testing.DpopKey()
        token = (await sign_up(client, key))["access_token"]
        # Every worker takes the token, so the refusals below are for the proof alone.
        for _ in range(20):
            alone = await client.call("GET", "/orders/mine", None, with_token(key, token, "GET", "/orders/mine"))
            assert alone.status == 200, log.read_text()
        for _ in range(10):
            headers = with_token(key, token, "GET", "/orders/mine")
            answers = await asyncio.gather(*[client.call("GET", "/orders/mine", None, headers) for _ in range(12)])
            assert sorted(one.status for one in answers) == [200] + [401] * 11, log.read_text()
    finally:
        os.killpg(server.pid, signal.SIGTERM)
        server.wait(timeout=30)


CLIENT = """
import { newKey, send } from "./dpop.mjs";
const API = process.argv[2];
const key = await newKey();
const account = { username: "ann", password: "correct horse battery" };
const signed = await send(key, `${API}/auth/sign-up`, { method: "POST", body: account });
const tokens = await signed.json();
const mine = await send(key, `${API}/orders/mine`, { token: tokens.access_token });
const body = { refresh_token: tokens.refresh_token };
const next = await send(key, `${API}/auth/refresh`, { method: "POST", body });
const other = await send(await newKey(), `${API}/orders/mine`, { token: tokens.access_token });
console.log(signed.status, tokens.token_type, mine.status, next.status, other.status);
"""


@pytest.mark.skipif(shutil.which("node") is None, reason="needs node")
async def test_the_javascript_client_of_the_page_works(tmp_path, serving):
    page = (Path(__file__).resolve().parents[2] / "docs" / "login.md").read_text(encoding="utf-8")
    (tmp_path / "dpop.mjs").write_text(re.search(r"^```js\n(.*?)^```", page, re.M | re.S)[1], encoding="utf-8")
    (tmp_path / "client.mjs").write_text(CLIENT, encoding="utf-8")
    text = config(tmp_path, "required", security="dpop_nonce = true")
    app = await made(tmp_path, text.replace(f'dpop_origins = ["{PUBLIC}"]\n', ""))
    async with serving(app) as (client, _):
        # The dev certificate is its own authority.
        done = await asyncio.to_thread(
            subprocess.run, ["node", "client.mjs", f"https://localhost:{client.port}"], cwd=tmp_path,
            env={**os.environ, "NODE_TLS_REJECT_UNAUTHORIZED": "0"}, capture_output=True, text=True, timeout=60)
    assert done.stdout.split() == ["200", "DPoP", "200", "200", "401"], done.stdout + done.stderr


async def test_a_release_app_without_an_address_does_not_start(tmp_path, monkeypatch):
    text = config(tmp_path, "optional").replace(f'dpop_origins = ["{PUBLIC}"]\n', "")
    monkeypatch.setenv("VECTOR_FLAVOR", "release")
    namespace: dict = {}
    exec(ORDERS.replace("app = App(Orders)\n", ""), namespace)
    with pytest.raises(StartupError, match="dpop_origins"):
        file_app(tmp_path, text, namespace["Orders"])


@pytest.mark.skipif(shutil.which("openssl") is None, reason="needs openssl")
def test_a_second_app_with_oidc_checks_the_same(tmp_path):
    pytest.importorskip("vector2.oidc")
    from test_login_two_apps import Pair

    def login(text):
        return text.replace("[login]\n", '[login]\ndpop = "optional"\n')

    def trust(text):
        return text.replace("[oidc]\n", '[oidc]\ndpop = "optional"\n')

    owner, thief = testing.DpopKey(), testing.DpopKey()
    with Pair(tmp_path, login, trust) as pair:
        issuer, other = Client(pair.login_port), Client(pair.trust_port)
        url = f"https://localhost:{pair.login_port}/auth/sign-up"
        headers = {"dpop": owner.proof("POST", url)}
        answer = issuer.send("POST", "/auth/sign-up", {"username": "ann", "password": PASSWORD}, headers)
        assert answer.status == 200 and answer.json["token_type"] == "DPoP", answer.text
        token = answer.json["access_token"]
        url = f"https://localhost:{pair.trust_port}/orders/mine"

        def mine(headers):
            return other.send("GET", "/orders/mine", None, headers)

        def proven(key):
            return {"authorization": f"DPoP {token}", "dpop": key.proof("GET", url, token=token)}

        good = proven(owner)
        assert mine(good).status == 200, mine(proven(owner)).text
        assert mine(good).status == 401, "the same proof again"
        refused(mine(proven(thief)), "invalid_token")
        refused(mine({"authorization": f"Bearer {token}"}), "invalid_token")
