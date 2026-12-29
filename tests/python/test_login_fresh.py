"""`fresh=` and `[security] fresh`: a dangerous route asks for a recent login.
Needs `sqlite`, `login`, `oidc`, openssl, curl and bash."""

import base64
import json
import os
import subprocess
import time
from dataclasses import dataclass

import pytest

from test_login_two_apps import PASSWORD, Pair, call

pytest.importorskip("vector2.login")

from vector2 import App, Caller, command, query, unit  # noqa: E402
from vector2.errors import StartupError  # noqa: E402

APP = """from vector2 import App, command, query, unit


@unit
class Orders:
    @query(allow="orders:read")
    async def mine(self) -> str:
        return "mine"

    @command(fresh="4s")
    async def close(self) -> str:
        return "closed"

    @command(allow="money:send")
    async def send(self) -> str:
        return "sent"


app = App(Orders)
"""


class Both(Pair):
    """The same two apps with the dangerous routes, and the permission list."""

    def __init__(self, folder):
        def login(text):
            text = text.replace('["orders:read"]', '["orders:read", "money:send"]\napi_keys = true')
            return text + '\n[security]\nfresh = ["money:send=4s"]\n'

        def trust(text):
            return text + '\n[security]\nfresh = ["money:send=4s"]\n'

        super().__init__(folder, login, trust)
        for app in (self.login, self.trust):
            (app / "app.py").write_text(APP, encoding="utf-8")

    def post(self, port, path, token=None, body=None):
        return call("POST", f"https://localhost:{port}{path}", token, body)


def claims(token):
    body = token.split(".")[1]
    return json.loads(base64.urlsafe_b64decode(body + "=" * (-len(body) % 4)))


def test_an_old_login_is_asked_again(tmp_path):
    with Both(tmp_path) as pair:
        url = f"https://localhost:{pair.login_port}"
        account = {"username": "ann", "password": PASSWORD}
        status, tokens = pair.post(pair.login_port, "/auth/sign-up", body=account)
        assert status == 200, tokens
        first = tokens["access_token"]
        ways = [(port, path) for port in (pair.login_port, pair.trust_port) for path in ("/orders/close", "/orders/send")]
        for port, path in ways:
            assert pair.post(port, path, first)[0] == 200, (port, path)
        status, made = pair.post(pair.login_port, "/auth/keys", first, {"name": "k", "password": PASSWORD,
                                                                        "permissions": ["money:send"]})
        assert status == 200, made
        for path in ("/orders/close", "/orders/send"):
            assert pair.post(pair.login_port, path, made["key"])[0] == 401, "a key is no login"

        time.sleep(6)
        for port, path in ways:
            status, body = pair.post(port, path, first)
            assert status == 401 and "insufficient_user_authentication" in body["error"]["message"], (port, path, body)
        head = subprocess.run(
            ["curl", "-sk", "-D", "-", "-o", "/dev/null", "-X", "POST", f"{url}/orders/close",
             "-H", f"authorization: Bearer {first}"], capture_output=True, text=True, timeout=30).stdout
        assert 'Bearer error="insufficient_user_authentication"' in head and 'max_age="4"' in head, head
        # The other routes go on.
        assert call("GET", f"{url}/orders/mine", first)[0] == 200

        # A refresh gives a new token with the same time of the login.
        status, again = pair.post(pair.login_port, "/auth/refresh", body={"refresh_token": tokens["refresh_token"]})
        assert status == 200, again
        assert claims(again["access_token"])["auth_time"] == claims(first)["auth_time"]
        assert pair.post(pair.login_port, "/orders/close", again["access_token"])[0] == 401

        # The password again.
        status, new = pair.post(pair.login_port, "/auth/login", body=account)
        assert status == 200, new
        for port, path in ways:
            assert pair.post(port, path, new["access_token"])[0] == 200, (port, path)


@unit
class Fixed:
    @command(fresh="5m")
    async def close(self) -> str:
        return "closed"


async def test_a_fixed_token_is_no_login(serving):
    async with serving(App(Fixed, tokens={"t": Caller("acme", "ann")}, config="[server]\nhttp_tcp = true\n")) as (client, _):
        assert (await client.call("POST", "/fixed/close", headers={"authorization": "Bearer t"})).status == 401


@pytest.mark.parametrize("mark, message", [
    (lambda: command(public=True, fresh="5m"), "either public=True or fresh"),
    (lambda: command(fresh="5"), "fresh is a time"),
    (lambda: query(fresh="31d"), "fresh is a time"),
])
def test_a_wrong_declaration_is_refused(mark, message):
    @unit
    class Wrong:
        @mark()
        async def close(self) -> str:
            return "closed"

    with pytest.raises(StartupError, match=message):
        App(Wrong, tokens={"t": Caller("acme", "ann")})


async def test_a_permission_that_no_route_asks_for_is_refused(serving):
    config = '[server]\nhttp_tcp = true\n[security]\nfresh = ["money:sned=5m"]\n'
    with pytest.raises(StartupError, match="money:sned"):
        async with serving(App(Fixed, tokens={"t": Caller("acme", "ann")}, config=config)):
            pass


@dataclass(frozen=True)
class Options:
    allow: str = ""


@dataclass(frozen=True)
class PaidOptions:
    price: str
    allow: str


@unit
class Backdoor:
    """`money:send` is on a route, and also on a way in that knows no login time."""

    @command(allow="money:send")
    async def send(self) -> str:
        return "sent"

    async def later(self) -> str:
        return "sent"


@pytest.mark.skipif(not os.environ.get("VECTOR2_TEST_WORK"), reason="VECTOR2_TEST_WORK is not set")
async def test_background_work_cannot_use_a_fresh_permission(serving):
    Backdoor.later.__vector_work__ = ("work", Options(allow="money:send"))
    config = '[server]\nhttp_tcp = true\n[modules]\nuse = ["work"]\n[security]\nfresh = ["money:send=5m"]\n'
    try:
        with pytest.raises(StartupError, match="cannot check the age"):
            async with serving(App(Backdoor, tokens={"t": Caller("acme", "ann")}, config=config)):
                pass
    finally:
        del Backdoor.later.__vector_work__



@unit
class Stepped:
    """The route asks for one permission, the step around it for `money:send`."""

    @command(allow="money:send")
    async def send(self) -> str:
        return "sent"

    @command(allow="orders:write")
    async def pay(self) -> str:
        return "paid"


PAID = """[server]
http_tcp = true
[modules]
use = ["db", "sqlite", "payments"]
[db]
kind = "sqlite"
name = "paid.db"
[payments]
network = "eip155:84532"
asset = "0x1111111111111111111111111111111111111111"
pay_to = "0x2222222222222222222222222222222222222222"
token_name = "USDC"
token_version = "2"
decimals = 6
facilitator = "https://facilitator.example"
[security]
fresh = ["money:send=5m"]
"""


@pytest.mark.skipif(not os.environ.get("VECTOR2_TEST_PAYMENTS"), reason="VECTOR2_TEST_PAYMENTS is not set")
async def test_a_step_of_a_module_cannot_use_a_fresh_permission(serving):
    Stepped.pay.__vector_door__ = ("payments", PaidOptions("0.01", "money:send"))
    try:
        with pytest.raises(StartupError, match="cannot check the age"):
            async with serving(App(Stepped, tokens={"t": Caller("acme", "ann")}, config=PAID)):
                pass
    finally:
        del Stepped.pay.__vector_door__
