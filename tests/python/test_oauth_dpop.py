"""Tokens of a program that are bound to its key (RFC 9449), from the module `oauth`.
Needs `sqlite`, `login`, `roles`, `oauth` and `testing`, and VECTOR2_TEST_ROLES."""

import base64
import hashlib
import json
from urllib.parse import urlencode

import pytest

testing = pytest.importorskip("vector2.testing")

from test_dpop import PUBLIC, proof, with_token  # noqa: E402
from test_oauth import BACK, LOGIN, SECRET, VERIFIER, made, settings, sign_up  # noqa: E402


def thumbprint(key) -> str:
    """RFC 7638, from the head of a proof."""
    head = key.proof("GET", PUBLIC).split(".")[0]
    jwk = json.loads(base64.urlsafe_b64decode(head + "=" * (-len(head) % 4)))["jwk"]
    text = json.dumps({name: jwk[name] for name in sorted(("crv", "kty", "x", "y"))}, separators=(",", ":"))
    return base64.urlsafe_b64encode(hashlib.sha256(text.encode()).digest()).decode().rstrip("=")


def bound(folder, dpop: str) -> str:
    text = settings(folder, login=LOGIN + f'dpop = "{dpop}"\n')
    return text.replace("[modules]", f'[security]\ndpop_origins = ["{PUBLIC}"]\n[modules]', 1)


async def ask(client, key=None, **form):
    headers = {"content-type": "application/x-www-form-urlencoded"} | (proof(key, "POST", "/oauth/token") if key else {})
    return await client.call("POST", "/oauth/token", urlencode(form), headers)


def redeem(client, code, key=None):
    return ask(client, key, grant_type="authorization_code", client_id="phone", code=code, redirect_uri=BACK, code_verifier=VERIFIER)


async def test_a_bound_token_and_its_refresh_token_need_the_key(serving, tmp_path):
    app = await made(tmp_path, bound(tmp_path, "optional"))
    owner, thief = testing.DpopKey(), testing.DpopKey()
    async with serving(app) as (client, _):
        ann = await sign_up(client, "ann")
        got = await redeem(client, await ann.code(), owner)
        assert got.status == 200 and got.json["token_type"] == "DPoP", got.text
        token = got.json["access_token"]
        path = "/orders/who"
        assert (await client.call("GET", path, None, with_token(owner, token, "GET", path))).status == 200
        for stolen in (client.bearer(token), with_token(thief, token, "GET", path)):
            assert (await client.call("GET", path, None, stolen)).status == 401
        again = {"grant_type": "refresh_token", "client_id": "phone", "refresh_token": got.json["refresh_token"]}
        for who in (None, thief):
            assert (await ask(client, who, **again)).json["error"] == "invalid_grant"
        # The tries of the thief ended nothing.
        assert (await ask(client, owner, **again)).json["token_type"] == "DPoP"
        # A client without a key goes on as before.
        plain = await redeem(client, await ann.code())
        assert plain.json["token_type"] == "Bearer"
        # A code that was asked for with a key is given to that key only.
        for who, status in ((thief, 400), (None, 400), (owner, 200)):
            assert (await redeem(client, await ann.code(dpop_jkt=thumbprint(owner)), who)).status == status


async def test_where_bound_tokens_are_required_nobody_gets_another(serving, tmp_path):
    app = await made(tmp_path, bound(tmp_path, "required"))
    key = testing.DpopKey()
    async with serving(app) as (client, _):
        sent = {"grant_type": "client_credentials", "client_id": "nightly", "client_secret": SECRET}
        refused = await ask(client, **sent)
        assert (refused.status, refused.json["error"]) == (400, "invalid_dpop_proof")
        got = await ask(client, key, **sent)
        assert got.json["token_type"] == "DPoP"
        assert (await client.call("GET", "/orders/who", None, client.bearer(got.json["access_token"]))).status == 401
        good = with_token(key, got.json["access_token"], "GET", "/orders/who")
        assert (await client.call("GET", "/orders/who", None, good)).json == ["acme", "client:nightly"]
