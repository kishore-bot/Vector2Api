"""DPoP through the other ways: `vector2 call`, GraphQL, `fresh=`, CORS of a page
and the secret of the nonce. Needs `sqlite` and `login`."""

import asyncio
import json
import os
import signal
import subprocess
import sys

import pytest

from conftest import file_app, make_tables
from test_dpop import ORDERS, PASSWORD, PUBLIC, config, made, proof, refused, sign_up, with_token
from test_login_guide import free_port, wait_for

pytest.importorskip("vector2.login")
testing = pytest.importorskip("vector2.testing")

from vector2 import command, query, unit  # noqa: E402

ACCOUNT = {"username": "ann", "password": PASSWORD}


@unit
class Money:
    @query(allow="orders:read")
    async def mine(self) -> str:
        return "mine"

    @command(fresh="1s")
    async def close(self) -> str:
        return "closed"


async def app_of(tmp_path, text):
    app = file_app(tmp_path, text, Money)
    await make_tables(app, tmp_path)
    return app


async def test_fresh_asks_for_a_new_login_also_with_a_bound_token(tmp_path, serving):
    app = await app_of(tmp_path, config(tmp_path, "optional"))
    key = testing.DpopKey()
    async with serving(app) as (client, _):
        token = (await sign_up(client, key))["access_token"]
        path = "/money/close"
        assert (await client.call("POST", path, None, with_token(key, token, "POST", path))).status == 200
        await asyncio.sleep(2.1)
        answer = await client.call("POST", path, None, with_token(key, token, "POST", path))
        assert answer.status == 401 and "insufficient_user_authentication" in answer.headers["www-authenticate"]


async def test_a_page_may_send_a_proof_and_read_the_nonce(tmp_path, serving):
    app = await made(tmp_path, config(tmp_path, "optional", security="dpop_nonce = true"))
    key = testing.DpopKey()
    async with serving(app) as (client, _):
        page = {"origin": "https://shop.test"}
        asked = {**page, "access-control-request-method": "POST",
                 "access-control-request-headers": "authorization, dpop, content-type"}
        allowed = await client.call("OPTIONS", "/auth/sign-up", None, asked)
        assert allowed.status in (200, 204), allowed.text
        assert "dpop" in allowed.headers["access-control-allow-headers"]
        answer = await client.call("POST", "/auth/sign-up", ACCOUNT, {**page, **proof(key, "POST", "/auth/sign-up")})
        shown = answer.headers["access-control-expose-headers"]
        assert answer.status == 400 and "DPoP-Nonce" in shown and "WWW-Authenticate" in shown, shown


async def test_the_secret_of_the_nonce_is_shared_by_two_machines(tmp_path, serving):
    text = config(tmp_path, "optional", security="dpop_nonce = true")
    (tmp_path / "vector.toml").write_text(text, encoding="utf-8")
    secret = "a secret of all machines, 32 characters or more"
    for words, stdin in ((["secrets", "init"], None), (["secrets", "set", "security.dpop_nonce_key"], secret)):
        ran = subprocess.run([sys.executable, "-m", "vector2", *words], cwd=tmp_path, input=stdin,
                             capture_output=True, text=True, timeout=60)
        assert ran.returncode == 0, ran.stdout + ran.stderr
    key, path = testing.DpopKey(), "/auth/sign-up"
    async with serving(await made(tmp_path, text)) as (client, _):
        nonce = (await client.call("POST", path, ACCOUNT, proof(key, "POST", path))).headers["dpop-nonce"]
    async with serving(await made(tmp_path, text)) as (client, _):
        answer = await client.call("POST", path, ACCOUNT, proof(key, "POST", path, nonce=nonce))
        assert answer.status == 200, answer.text


async def test_graphql_checks_the_same(tmp_path, serving):
    pytest.importorskip("vector2.graphql")
    text = config(tmp_path, "optional").replace('"sqlite", "login"', '"sqlite", "login", "graphql"')
    app = await made(tmp_path, text)
    key = testing.DpopKey()
    async with serving(app) as (client, _):
        token = (await sign_up(client, key))["access_token"]
        field = {"query": "{ordersMine}"}
        answer = await client.call("POST", "/graphql", field, with_token(key, token, "POST", "/graphql"))
        assert answer.json == {"data": {"ordersMine": "mine"}}, answer.text
        refused(await client.call("POST", "/graphql", field, client.bearer(token)), "invalid_token")
        thief = with_token(testing.DpopKey(), token, "POST", "/graphql")
        refused(await client.call("POST", "/graphql", field, thief), "invalid_token")


def call(folder, *words, key, token=None, body=None) -> dict:
    env = {**os.environ, "VECTOR2_DPOP_KEY": str(folder / "client.key")} if key else dict(os.environ)
    env.pop("VECTOR_TOKEN", None)
    if token:
        env["VECTOR_TOKEN"] = token
    ran = subprocess.run([sys.executable, "-m", "vector2", "call", *words, "--json"], cwd=folder, env=env,
                         input=body, capture_output=True, text=True, timeout=60)
    assert ran.returncode == 0, ran.stdout + ran.stderr
    return json.loads(ran.stdout.strip().splitlines()[-1])


@pytest.mark.skipif(sys.platform != "linux", reason="stops the server by its process group")
def test_vector2_call_sends_proofs(tmp_path):
    port = free_port()
    text = config(tmp_path, "required", security="dpop_nonce = true")
    text = text.replace(f'dpop_origins = ["{PUBLIC}"]\n', "")
    asyncio.run(made(tmp_path, text))
    (tmp_path / "app.py").write_text(ORDERS, encoding="utf-8")
    log = tmp_path / "server.log"
    with log.open("w") as out:
        server = subprocess.Popen([sys.executable, "-m", "vector2", "dev", "--port", str(port)], cwd=tmp_path,
                                  stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
    try:
        wait_for(port, server, log)
        url = ["--url", f"https://localhost:{port}"]
        body = json.dumps(ACCOUNT)
        signed = call(tmp_path, "POST", "/auth/sign-up", *url, key=True, body=body)
        assert signed["status"] == 200, (signed, log.read_text())
        token = json.loads(signed["body"])["access_token"]
        assert (tmp_path / "client.key").stat().st_mode & 0o777 == 0o600
        mine = call(tmp_path, "GET", "/orders/mine", *url, key=True, token=token)
        assert mine["status"] == 200, mine
        assert call(tmp_path, "GET", "/orders/mine", *url, key=False, token=token)["status"] == 401
    finally:
        os.killpg(server.pid, signal.SIGTERM)
        server.wait(timeout=30)
