"""Paid routes under attack, on a served app with a facilitator of our own: one payment sent
many times at once, on another route, by another tenant, through GraphQL, and a facilitator
that answers wrongly. Needs the modules `payments` and `graphql` installed and
VECTOR2_TEST_PAYMENTS set; otherwise it is skipped."""

import asyncio
import base64
import contextlib
import json
import os
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

if not os.environ.get("VECTOR2_TEST_PAYMENTS"):
    pytest.skip("VECTOR2_TEST_PAYMENTS is not set", allow_module_level=True)

from vector2 import App, Caller, _loop, command, payments, unit  # noqa: E402
from conftest import TCP, own_database  # noqa: E402

PAY_TO, ASSET, FROM = ("0x" + digit * 40 for digit in "213")
TOKENS = {"ann": Caller("acme", "ann"), "eve": Caller("globex", "ann")}
RUNS: list[str] = []


@unit
class Shop:
    @payments.paid("0.01")
    @command(public=True)
    async def make(self) -> str:
        RUNS.append("make")
        await asyncio.sleep(0.2)
        return "the goods"

    @payments.paid("0.01")
    @command(public=True)
    async def other(self) -> str:
        RUNS.append("other")
        return "other goods"


class Facilitator(BaseHTTPRequestHandler):
    # What /verify and /settle answer: (status, headers, body).
    answers: dict = {}
    asked: list[str] = []
    # Seconds before the answer.
    slow: dict[str, float] = {}

    def do_POST(self):
        self.rfile.read(int(self.headers["content-length"]))
        action = self.path.strip("/")
        self.asked.append(action)
        good = {"isValid": True} if action == "verify" else {"success": True, "transaction": "0xabc"}
        status, headers, body = self.answers.get(action, (200, {}, json.dumps(good).encode()))
        time.sleep(self.slow.get(action, 0))
        # Status 0: no answer within the time of the module.
        if not status:
            time.sleep(3)
            return
        self.send_response(status)
        for name, value in {**headers, "content-length": str(len(body))}.items():
            self.send_header(name, value)
        self.end_headers()
        with contextlib.suppress(OSError):
            self.wfile.write(body)

    def log_message(self, *args):
        pass


def payment(nonce: int, **changed) -> str:
    terms = {"scheme": "exact", "network": "eip155:84532", "amount": "10000", "asset": ASSET, "payTo": PAY_TO}
    authorization = {"from": FROM, "to": PAY_TO, "value": "10000", "validAfter": "0",
                     "validBefore": "99999999999", "nonce": f"0x{nonce:064x}", **changed}
    payload = {"x402Version": 2, "accepted": terms,
               "payload": {"signature": "0x" + "ab" * 65, "authorization": authorization}}
    return base64.b64encode(json.dumps(payload).encode()).decode()


class Migrate:
    def __init__(self):
        self.left = [("db.command/1", "", ["migrate"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


@pytest.mark.parametrize("kind", ["sqlite", "postgres"])
async def test_one_payment_serves_one_call_and_a_bad_facilitator_gives_nothing(kind, serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    if kind == "sqlite":
        db, modules = f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/pay.db"\n', '"db", "sqlite"'
    else:
        _, db = own_database("v2_paid_test")
        db = db and "[db]\n" + db.removeprefix("[db]\n")
        if db is None:
            pytest.skip("VECTOR2_TEST_DB is not set")
        modules = '"db", "postgres"'
    net = ThreadingHTTPServer(("127.0.0.1", 0), Facilitator)
    threading.Thread(target=net.serve_forever, daemon=True).start()
    config = (
        f'{TCP}[modules]\nuse = [{modules}, "payments", "graphql"]\n{db}\n[payments]\nnetwork = "eip155:84532"\n'
        f'asset = "{ASSET}"\npay_to = "{PAY_TO}"\ntoken_name = "T"\ntoken_version = "1"\ntimeout = 2\n'
        f'facilitator = "http://127.0.0.1:{net.server_port}"\n'
    )
    Facilitator.answers, Facilitator.asked = {}, []
    RUNS.clear()
    try:
        app = App(Shop, tokens=TOKENS, config=config)
        await _loop._command(app, Migrate(), str(tmp_path), "dev")
        async with serving(app) as (client, _):
            async def pay(nonce, path="/shop/make", token="ann", header=None):
                headers = client.bearer(token) if token else {}
                headers["payment-signature"] = header or payment(nonce)
                return await client.call("POST", path, None, headers)

            # Thirty times at once: one run, and every other answer asks for no new payment. One that
            # comes while the payment is settled is told to send the same again (docs/payments.md).
            Facilitator.slow = {"settle": 0.3}
            first = asyncio.create_task(pay(1))
            while "settle" not in Facilitator.asked:
                await asyncio.sleep(0.01)
            waits = await pay(1)
            assert (waits.status, waits.error) == (503, "E_PAYMENT_UNKNOWN"), waits.body
            assert (await first).status == 200
            Facilitator.slow, Facilitator.asked = {}, []
            RUNS.clear()
            replies = await asyncio.gather(*(pay(9) for _ in range(30)))
            assert RUNS == ["make"]
            said = {(r.status, r.error) for r in replies if r.status != 200}
            assert said <= {(409, "E_PAYMENT_IN_USE"), (503, "E_PAYMENT_UNKNOWN")}, said
            assert Facilitator.asked.count("settle") == 1
            # Sent again, every one of them gets the answer that was paid for.
            again = await asyncio.gather(*(pay(9) for _ in range(5)))
            assert [r.status for r in again] == [200] * 5 and len({r.body for r in again}) == 1
            assert RUNS == ["make"] and Facilitator.asked.count("settle") == 1

            # The same payment somewhere else: refused, nothing runs, the answer is not given.
            for where in [{"path": "/shop/other"}, {"token": "eve"}, {"token": None}]:
                reply = await pay(1, **where)
                assert reply.status == 409 and b"goods" not in reply.body, (where, reply.status, reply.body)
            changed = [payment(2, value="1"),
                       payment(2, to=FROM), payment(2, validBefore="1"), payment(2, validAfter="99999999998")]
            for header in changed:
                reply = await pay(0, header=header)
                assert reply.status in (402, 409) and b"goods" not in reply.body, (reply.status, reply.body)
            # GraphQL runs the route, so the route's price holds there.
            asked = {"query": "mutation { shopMake }"}
            reply = await client.call("POST", "/graphql", asked, client.bearer("ann"))
            assert b"goods" not in reply.body and b"errors" in reply.body, reply.body
            assert RUNS == ["make"]

            # A facilitator that says neither yes nor no gives no answer away.
            redirect = (302, {"location": "/verify"}, b"")
            huge = (200, {}, b'{"success":true,"transaction":"' + b"a" * 200_000 + b'"}')
            odd = (200, {}, b'{"success":"true"}')
            for number, bad in enumerate([redirect, huge, odd, (500, {}, b'{"success":true}'), (200, {}, b"no"), (0, {}, b"")]):
                Facilitator.answers = {"settle": bad}
                reply = await pay(10 + number)
                assert reply.status == 503 and b"goods" not in reply.body, (number, reply.status, reply.body)
                assert "payment-response" not in reply.headers
                Facilitator.answers = {"verify": bad}
                reply = await pay(20 + number)
                assert reply.status == 503 and b"goods" not in reply.body, (number, reply.status, reply.body)
    finally:
        net.shutdown()
        net.server_close()
