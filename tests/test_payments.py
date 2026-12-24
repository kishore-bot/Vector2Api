"""x402 over real HTTP/3 (curl as the client) with a fake facilitator on localhost.

The fake facilitator is a local HTTP server, so no provider, key or money is involved.
Its answers depend on the payment's signature: "0xBAD" is invalid, "0xSETTLEFAIL" does not settle,
"0xSLOW" answers after the gate's timeout, "0xSETTLESLOW" settles after the gate's timeout. Each test checks that the operation runs only after
a valid verify, and never twice for one payment.
"""

import asyncio
import base64
import json
import threading
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from decimal import Decimal

import pytest

from vector2 import App, Caller, Db, Model, cached, command, key, query, unit
from vector2.config.settings import Config
from vector2.core.errors import StartupError
from vector2.data import audit
from vector2.data.db import open_db
from vector2.data.tx import Contended, Transaction
from vector2.payments import PaymentGate, PaymentReceipt, paid
from vector2.payments import x402
from vector2.core.osfs import selector_loop_factory

NET = "test-net"
ASSET = "0x00000000000000000000000000000000000000aa"
PAY_TO = "0x00000000000000000000000000000000000000bb"
PAYER = "0x00000000000000000000000000000000000000cc"


class Sale(Model, table="paid_sales"):
    id: int = key()
    item: str


@dataclass
class Answer:
    answer: int


@dataclass
class Bought:
    bought: bool


@dataclass
class Fake:
    calls: list = field(default_factory=list)
    lock: threading.Lock = field(default_factory=threading.Lock)


def fake_facilitator():
    state = Fake()

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            action = self.path.rsplit("/", 1)[-1]
            signature = body["paymentPayload"]["payload"]["signature"]
            with state.lock:
                state.calls.append((action, signature))
            if (action, signature) in (("verify", "0xSLOW"), ("settle", "0xSETTLESLOW")):
                threading.Event().wait(2)
            if (action, signature) == ("settle", "0xSETTLEODD"):
                answer = {}  # neither success nor failure
                data = json.dumps(answer).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
                return
            if action == "verify":
                answer = {"isValid": signature != "0xBAD", "payer": PAYER}
                if signature == "0xBAD":
                    answer["invalidReason"] = "bad_signature"
            else:
                answer = {"success": signature != "0xSETTLEFAIL", "payer": PAYER, "network": NET,
                          "transaction": "0xFAKETX", "errorReason": "insufficient_funds"}
            data = json.dumps(answer).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return f"http://127.0.0.1:{server.server_address[1]}", state, server


def payment(signature="0xGOOD", nonce="0x01", amount="10000", asset=ASSET, network=NET, **extra):
    return {
        "x402Version": 2,
        "accepted": {"scheme": "exact", "network": network, "amount": amount, "asset": asset,
                     "payTo": PAY_TO, "maxTimeoutSeconds": 60},
        "payload": {"signature": signature, "authorization": {"nonce": nonce}, **extra},
    }


async def rows_of(db, sql):
    return (await db._run(sql, []))[0]


def header(value):
    return x402.encode(value)


async def call(tls, port, path, payload=None, *, extra=()):
    options = ["-i", "-X", "GET"]
    if payload is not None:
        options += ["-H", f"PAYMENT-SIGNATURE: {header(payload)}"]
    options += list(extra)
    process = await tls.start(port, path, *options)
    out, _ = await process.communicate()
    head, _, body = out.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").split("\r\n")
    status = int(lines[0].split()[1])
    headers = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        if name:
            headers[name.lower()] = value.strip()
    return status, headers, body


def run_app(tls, database, url, main, *, ap2_key=None, runs=None):
    """Starts the app with one paid operation. `main(server, db, gate)` does the checks."""

    async def run():
        async with open_db(Config({"database": database}).database) as db:
            await db.create_tables(PaymentReceipt, audit.AuditRow)
            gate = PaymentGate(facilitator=url, network=NET, asset=ASSET, pay_to=PAY_TO,
                               timeout=0.5, ap2_key=ap2_key)
            gate.bind(db)

            @unit(path="/paid")
            class Paid:
                @query(public=True)
                @paid(gate, "0.01")
                async def answer(self) -> Answer:
                    runs.append(1)
                    return Answer(42)

            app = App(Paid, tokens={})
            async with asyncio.timeout(60), app.serve(**tls.files) as server:
                await main(server, db, gate)

    asyncio.run(run(), loop_factory=selector_loop_factory())


def test_unpaid_call_gets_402_with_requirements_and_does_not_run(tls, database):
    url, _, server = fake_facilitator()
    runs = []

    async def main(srv, db, gate):
        status, headers, body = await call(tls, srv.port, "/paid/answer")
        assert status == 402
        required = json.loads(base64.b64decode(headers["payment-required"]))
        terms = json.loads(body)["accepts"][0]
        assert terms == {"scheme": "exact", "network": NET, "amount": "10000", "asset": ASSET,
                         "payTo": PAY_TO, "maxTimeoutSeconds": 60}
        assert required == terms
        assert json.loads(body)["x402Version"] == 2
        assert runs == []

    try:
        run_app(tls, database, url, main, runs=runs)
    finally:
        server.shutdown()
        server.server_close()


def test_valid_payment_is_verified_run_settled_and_audited(tls, database):
    url, state, server = fake_facilitator()
    runs = []

    async def main(srv, db, gate):
        status, headers, body = await call(tls, srv.port, "/paid/answer", payment())
        assert status == 200
        assert json.loads(body) == {"answer": 42}
        receipt = json.loads(base64.b64decode(headers["payment-response"]))
        assert receipt == {"success": True, "transaction": "0xFAKETX", "network": NET, "payer": PAYER}
        assert runs == [1]
        assert [action for action, _ in state.calls] == ["verify", "settle"]
        rows = await rows_of(db, "SELECT action, detail FROM audit_rows ORDER BY seq")
        assert rows[0]["action"] == "payment.served"
        assert "0xGOOD" not in str(rows) and "0x01" not in rows[0]["detail"]

    try:
        run_app(tls, database, url, main, runs=runs)
    finally:
        server.shutdown()
        server.server_close()


def test_replayed_payment_is_refused_once_used(tls, database):
    url, state, server = fake_facilitator()
    runs = []

    async def main(srv, db, gate):
        assert (await call(tls, srv.port, "/paid/answer", payment(nonce="0x77")))[0] == 200
        status, _, body = await call(tls, srv.port, "/paid/answer", payment(signature="0xOTHER", nonce="0x77"))
        assert status == 402
        assert json.loads(body)["error"] == "This payment was already used."
        assert runs == [1]
        assert [a for a, _ in state.calls].count("settle") == 1

    try:
        run_app(tls, database, url, main, runs=runs)
    finally:
        server.shutdown()
        server.server_close()


def test_invalid_payment_is_refused_before_the_operation_runs(tls, database):
    url, state, server = fake_facilitator()
    runs = []

    async def main(srv, db, gate):
        status, _, body = await call(tls, srv.port, "/paid/answer", payment(signature="0xBAD"))
        assert status == 402
        assert "bad_signature" in json.loads(body)["error"]
        assert runs == []
        assert [a for a, _ in state.calls] == ["verify"]

    try:
        run_app(tls, database, url, main, runs=runs)
    finally:
        server.shutdown()
        server.server_close()


def test_facilitator_timeout_fails_closed(tls, database):
    url, state, server = fake_facilitator()
    runs = []

    async def main(srv, db, gate):
        status, _, _ = await call(tls, srv.port, "/paid/answer", payment(signature="0xSLOW"))
        assert status == 503
        assert runs == []

    try:
        run_app(tls, database, url, main, runs=runs)
    finally:
        server.shutdown()
        server.server_close()


def test_settle_failure_withholds_the_result_and_is_recorded(tls, database):
    url, state, server = fake_facilitator()
    runs = []

    async def main(srv, db, gate):
        status, headers, body = await call(tls, srv.port, "/paid/answer", payment(signature="0xSETTLEFAIL"))
        assert status == 402
        assert b'"answer":42' not in body
        assert "payment-response" not in headers
        assert "insufficient_funds" in json.loads(body)["error"]
        assert runs == [1]  # the operation ran; the owner decides on a refund
        rows = await rows_of(db, "SELECT status FROM payment_receipts")
        assert rows == [{"status": "settle_failed"}]
        audit_rows = await rows_of(db, "SELECT action FROM audit_rows ORDER BY seq")
        assert audit_rows[-1]["action"] == "payment.unsettled"
        # The same payment is never served a second time.
        assert (await call(tls, srv.port, "/paid/answer", payment(signature="0xSETTLEFAIL")))[0] == 402
        assert runs == [1]

    try:
        run_app(tls, database, url, main, runs=runs)
    finally:
        server.shutdown()
        server.server_close()


@pytest.mark.parametrize("change", [
    {"amount": "9999"}, {"asset": "0x00000000000000000000000000000000000000ff"}, {"network": "other-net"},
])
def test_wrong_amount_asset_or_network_is_refused(tls, database, change):
    url, state, server = fake_facilitator()
    runs = []

    async def main(srv, db, gate):
        status, _, body = await call(tls, srv.port, "/paid/answer", payment(**change))
        assert status == 402
        assert json.loads(body)["error"] == "The payment is for other terms."
        assert runs == []
        assert state.calls == []

    try:
        run_app(tls, database, url, main, runs=runs)
    finally:
        server.shutdown()
        server.server_close()


def test_garbage_header_is_refused(tls, database):
    url, state, server = fake_facilitator()
    runs = []

    async def main(srv, db, gate):
        process = await tls.start(srv.port, "/paid/answer", "-i", "-H", "PAYMENT-SIGNATURE: !!not-base64")
        out, _ = await process.communicate()
        assert out.split(b" ")[1] == b"402"
        assert runs == []

    try:
        run_app(tls, database, url, main, runs=runs)
    finally:
        server.shutdown()
        server.server_close()


def test_price_must_be_an_exact_decimal_string():
    gate = PaymentGate(facilitator="http://127.0.0.1:9", network=NET, asset=ASSET, pay_to=PAY_TO)
    assert gate.units("0.01") == 10000
    assert gate.units("2") == 2_000_000
    for bad in (0.01, "0.0000001", "-1", "abc", "NaN", "0"):
        with pytest.raises((TypeError, ValueError)):
            gate.units(bad)
    with pytest.raises(ValueError):
        PaymentGate(facilitator="file:///etc/passwd", network=NET, asset=ASSET, pay_to=PAY_TO)
    assert Decimal(gate.units("0.5")) == Decimal(500000)


@pytest.mark.parametrize("signature", ["0xSETTLESLOW", "0xSETTLEODD"])
def test_settle_timeout_withholds_the_result_without_asking_for_a_new_payment(tls, database, signature):
    # A settle that times out, or answers neither success nor failure, may still have moved
    # the money. A new 402 with fresh terms would invite a second payment, so the answer is
    # 503 and the claim says "unknown".
    url, state, server = fake_facilitator()
    runs = []

    async def main(srv, db, gate):
        status, headers, body = await call(tls, srv.port, "/paid/answer", payment(signature=signature))
        assert status == 503
        assert b'"answer":42' not in body
        assert "payment-required" not in headers and "payment-response" not in headers
        assert "accepts" not in json.loads(body)
        assert runs == [1]
        assert await rows_of(db, "SELECT status FROM payment_receipts") == [{"status": "settle_unknown"}]
        audit_rows = await rows_of(db, "SELECT action, detail FROM audit_rows ORDER BY seq")
        assert audit_rows[-1]["action"] == "payment.unsettled"
        assert "settle_unknown" in str(audit_rows[-1]["detail"])
        # The same payment is not run again.
        assert (await call(tls, srv.port, "/paid/answer", payment(signature=signature)))[0] == 402
        assert runs == [1]

    try:
        run_app(tls, database, url, main, runs=runs)
    finally:
        server.shutdown()
        server.server_close()


def test_replay_id_ignores_the_case_of_a_hex_nonce_and_refuses_mixed_payloads(tls, database):
    url, state, server = fake_facilitator()
    runs = []

    async def main(srv, db, gate):
        assert (await call(tls, srv.port, "/paid/answer", payment(nonce="0xAB")))[0] == 200
        status, _, body = await call(tls, srv.port, "/paid/answer", payment(nonce="0xab"))
        assert status == 402
        assert json.loads(body)["error"] == "This payment was already used."
        # A payload with both a nonce and a transaction has two possible ids. It is refused.
        status, _, _ = await call(tls, srv.port, "/paid/answer", payment(nonce="0x02", transaction="AQID"))
        assert status == 402
        # A payload with neither has no id the payer cannot change. It is refused too.
        bare = payment()
        bare["payload"] = {"signature": "0xGOOD", "junk": "1"}
        status, _, body = await call(tls, srv.port, "/paid/answer", bare)
        assert status == 402 and "nonce" in json.loads(body)["error"]
        assert runs == [1]

    try:
        run_app(tls, database, url, main, runs=runs)
    finally:
        server.shutdown()
        server.server_close()


def test_a_paid_command_never_runs_or_settles_twice_after_a_conflict(tls, database, monkeypatch):
    # A deadlock at the command's commit, after /settle, must not run the command again:
    # the money has moved. The claim, its status and the audit row are kept, even though
    # the command's own transaction failed (its row is gone).
    url, state, server = fake_facilitator()
    runs = []
    commit = Transaction.commit

    async def conflict_once(self):
        if self.where.endswith("buy") and not getattr(conflict_once, "done", False):
            conflict_once.done = True
            raise Contended("a deadlock at commit")
        await commit(self)

    monkeypatch.setattr(Transaction, "commit", conflict_once)

    async def run():
        async with open_db(Config({"database": database}).database) as db:
            await db.create_tables(PaymentReceipt, audit.AuditRow, Sale)
            gate = PaymentGate(facilitator=url, network=NET, asset=ASSET, pay_to=PAY_TO, timeout=0.5)
            gate.bind(db)

            @unit(path="/paid")
            class Paid:
                db: Db

                @command(public=True)
                @paid(gate, "0.01")
                async def buy(self) -> Bought:
                    runs.append(1)
                    await self.db.add(Sale(item="answer"))
                    return Bought(True)

            app = App(Paid, tokens={}, config={"database": database})
            async with asyncio.timeout(60), app.serve(**tls.files) as srv:
                status, _, body = await call(tls, srv.port, "/paid/buy", payment(nonce="0x99"),
                                          extra=("-X", "POST"))
                assert status == 409, (body, runs, state.calls)
                assert runs == [1]
                assert [a for a, _ in state.calls] == ["verify", "settle"]
                assert await rows_of(db, "SELECT status FROM payment_receipts") == [{"status": "settled"}]
                assert await rows_of(db, "SELECT item FROM paid_sales") == []
                audit_rows = await rows_of(db, "SELECT action FROM audit_rows ORDER BY seq")
                assert audit_rows[-1]["action"] == "payment.served"

    try:
        asyncio.run(run(), loop_factory=selector_loop_factory())
    finally:
        server.shutdown()
        server.server_close()


def test_a_paid_operation_cannot_be_cached():
    # A cache hit would skip the gate and serve the paid answer for free.
    gate = PaymentGate(facilitator="http://127.0.0.1:9", network=NET, asset=ASSET, pay_to=PAY_TO)

    @unit(path="/paid")
    class Paid:
        @cached(ttl="1m", share="public")
        @query(public=True)
        @paid(gate, "0.01")
        async def answer(self) -> int:
            return 42

    with pytest.raises(StartupError, match="paid"):
        App(Paid, config={})


def test_a_paid_command_cannot_be_idempotent(database):
    # A stored answer would be served again without a payment, and the stored copy of a
    # withheld answer would be the 402 or 503.
    gate = PaymentGate(facilitator="http://127.0.0.1:9", network=NET, asset=ASSET, pay_to=PAY_TO)

    @unit(path="/paid")
    class Paid:
        @command(idempotent=True)
        @paid(gate, "0.01")
        async def buy(self) -> int:
            return 42

    with pytest.raises(StartupError, match="paid"):
        App(Paid, config={"database": database}, tokens={"t": Caller("acme", "u1", ())})


def test_nothing_is_charged_when_the_payment_cannot_be_marked_before_settle(tls, database):
    # Before /settle the claim is marked "settling". When that write fails (a full pool,
    # a lost database), no money has moved yet, so the answer is 503 and settle is not called.
    url, state, server = fake_facilitator()
    runs = []

    async def main(srv, db, gate):
        status_of = gate._status

        async def fail_settling(receipt_id, status):
            if status == "settling":
                raise Contended("no connection")
            await status_of(receipt_id, status)

        gate._status = fail_settling
        status, headers, body = await call(tls, srv.port, "/paid/answer", payment(nonce="0x31"))
        assert status == 503 and "payment-required" not in headers
        assert b'"answer":42' not in body
        assert [a for a, _ in state.calls] == ["verify"]

    try:
        run_app(tls, database, url, main, runs=runs)
    finally:
        server.shutdown()
        server.server_close()


def test_a_settled_payment_is_served_even_when_its_audit_row_fails(tls, database):
    # The money has moved, so a failed record after settle is logged, not paid for again.
    url, state, server = fake_facilitator()
    runs = []

    async def main(srv, db, gate):
        async def broken_log(*args):
            raise Contended("audit conflict")

        gate._log = broken_log
        status, headers, body = await call(tls, srv.port, "/paid/answer", payment(nonce="0x32"))
        assert status == 200 and json.loads(body) == {"answer": 42}
        assert "payment-response" in headers
        assert await rows_of(db, "SELECT status FROM payment_receipts") == [{"status": "settled"}]

    try:
        run_app(tls, database, url, main, runs=runs)
    finally:
        server.shutdown()
        server.server_close()


def _solana_tx(fee_payer_slot: bytes, message: bytes) -> bytes:
    # Two signatures (compact-u16 count 2): the fee payer's slot, then the payer's.
    return bytes([2]) + fee_payer_slot + b"\x07" * 64 + message


def _basis(network, transaction):
    return x402.replay_basis({"accepted": {"network": network},
                              "payload": {"transaction": transaction}})


def test_replay_id_of_a_transaction_is_the_signed_message():
    net = "solana:5eykt4UsFv8P8NJdTREpY1vzqKqZKvdp"
    message = b"\x80message-with-blockhash-and-transfer"
    empty = base64.b64encode(_solana_tx(b"\x00" * 64, message)).decode()
    # The fee payer signs at settle and overwrites its slot, so junk there is the same payment.
    junk = base64.b64encode(_solana_tx(b"\x5a" * 64, message)).decode()
    assert _basis(net, empty) == _basis(net, junk)
    # Base64 with other unused bits decodes to the same bytes: the same payment, or refused.
    loose = base64.b64encode(b"\x01\x02").decode()  # "AQI="
    try:
        assert _basis("other:1", loose) == _basis("other:1", "AQJ=")
    except x402.Refused:
        pass
    # A different message is a different payment.
    assert _basis(net, empty) != _basis(net, base64.b64encode(_solana_tx(b"\x00" * 64, b"other")).decode())
    # Text that is not base64, or a Solana transaction that is cut short, is refused.
    for bad in ("not base64!", base64.b64encode(bytes([2]) + b"\x00" * 70).decode()):
        with pytest.raises(x402.Refused):
            _basis(net, bad)
