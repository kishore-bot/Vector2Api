"""Every token of the app at every door that is not its own. None opens one, and a try at
the wrong door uses nothing up: afterwards each works at its own. Needs what `test_oauth.py`
needs."""

import pytest

pytest.importorskip("vector2.login")

from test_oauth import DEVICE, PASSWORD, SECRET, form, made, redeem, refresh, settings, sign_up


async def tokens_of(client) -> dict[str, str]:
    """One token of each kind, all of ann or of a program that she let in."""
    ann = await sign_up(client, "ann")
    signed_in = (await client.call("POST", "/auth/login", {"username": "ann", "password": PASSWORD})).json
    fresh = client.bearer(signed_in["access_token"])
    key = await client.call("POST", "/auth/keys", {"name": "script", "password": PASSWORD, "permissions": ["orders:read"]}, fresh)
    assert key.status in (200, 201), key.text
    program = await redeem(client, await ann.code(scope="openid orders:read"))
    assert program.status == 200, program.text
    device = (await form(client, "/oauth/device_authorization", client_id="tv")).json
    return {
        "access": signed_in["access_token"],
        "refresh": signed_in["refresh_token"],
        "key": key.json["key"],
        "program": program.json["access_token"],
        "program refresh": program.json["refresh_token"],
        "id": program.json["id_token"],
        "code": await ann.code(),
        "device": device["device_code"],
        "typed": device["user_code"],
        "secret": SECRET,
    }


def doors(client) -> dict:
    """Each door, and how a token is shown there."""
    async def bearer(token):
        return await client.call("GET", "/orders/who", None, client.bearer(token))

    async def cookie(token):
        return await client.call("GET", "/orders/who", None, {"cookie": f"__Host-access={token}"})

    async def account(token):
        return await client.call("GET", "/auth/keys", None, client.bearer(token))

    async def session(token):
        return await client.call("POST", "/auth/refresh", {"refresh_token": token})

    async def polls(token):
        return await form(client, "/oauth/token", grant_type=DEVICE, client_id="tv", device_code=token)

    async def program(token):
        return await form(client, "/oauth/token", basic=("nightly", token), grant_type="client_credentials")

    return {
        "bearer": bearer, "cookie": cookie, "account": account, "session": session, "device": polls, "client": program,
        "program refresh": lambda token: refresh(client, token), "code": lambda token: redeem(client, token),
    }


# The cookie is another place for what goes into `Authorization`, with the same rights.
# A device code that nobody has confirmed answers "wait" at its own door: it gives nothing yet.
OWN = {
    "access": {"bearer", "cookie", "account"}, "refresh": {"session"}, "key": {"bearer", "cookie"}, "program": {"bearer", "cookie"},
    "program refresh": {"program refresh"}, "code": {"code"}, "secret": {"client"},
}


async def test_a_token_opens_its_own_door_and_no_other(serving, tmp_path):
    app = await made(tmp_path, settings(tmp_path))
    async with serving(app) as (client, _):
        tokens, ways = await tokens_of(client), doors(client)
        opened = []
        for kind, token in tokens.items():
            for door, show in ways.items():
                if door in OWN.get(kind, ()):
                    continue
                reply = await show(token)
                if reply.status not in (400, 401, 403) or "access_token" in reply.text:
                    opened.append((kind, door, reply.status, reply.text[:120]))
        assert opened == []
        for kind, own in OWN.items():
            for door in sorted(own):
                reply = await ways[door](tokens[kind])
                assert reply.status == 200, (kind, door, reply.status, reply.text)
