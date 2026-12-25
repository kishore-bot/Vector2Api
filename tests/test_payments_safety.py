"""One mandate pays once, the facilitator is reached safely, and a settled payment is never lost."""

import asyncio
import base64
import json
import logging
import re
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

from test_payments import NET, PAY_TO, ASSET, call, fake_facilitator, payment, rows_of, run_app
from vector2.core.errors import Unavailable
from vector2.data.migrate.catalog import FRAMEWORK_MODELS
from vector2.data.tx import Contended
from vector2.payments import PaymentGate, PaymentReceipt, x402

OPERATION = "run_app.<locals>.run.<locals>.Paid.answer"


@pytest.fixture
def facilitator():
    url, state, server = fake_facilitator()
    yield url, state
    server.shutdown()
    server.server_close()


def mandate_and_key():
    pytest.importorskip("cryptography", reason="the payments extra is not installed")
    from cryptography.hazmat.primitives import serialization
    from cryptography.hazmat.primitives.asymmetric import ec

    from test_payments_ap2 import mandate

    private = ec.generate_private_key(ec.SECP256R1())
    pem = private.public_key().public_bytes(serialization.Encoding.PEM,
                                            serialization.PublicFormat.SubjectPublicKeyInfo)
    checkout = {"operation": OPERATION, "amount": "10000", "asset": ASSET, "network": NET, "payTo": PAY_TO}
    return mandate(private, checkout=checkout), pem


def respelled(token: str) -> list[str]:
    """The same signed mandate, with its signature written in other ways."""
    head, body, signature = token.split(".")
    raw = base64.urlsafe_b64decode(signature + "==")
    order = 0xFFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551
    other = raw[:32] + (order - int.from_bytes(raw[32:], "big")).to_bytes(32, "big")
    mirrored = base64.urlsafe_b64encode(other).rstrip(b"=").decode()
    return [f"{head}.{body}.{mirrored}", f"{head}.{body}.{signature}!"]


async def paid_call(tls, port, nonce, token):
    return await call(tls, port, "/paid/answer", payment(nonce=nonce), extra=("-H", f"AP2-MANDATE: {token}"))


def test_one_mandate_pays_once(tls, database, facilitator):
    url, state = facilitator
    token, pem = mandate_and_key()
    runs = []

    async def main(srv, db, gate):
        assert (await paid_call(tls, srv.port, "0x01", token))[0] == 200
        for number, again in enumerate([token, *respelled(token)]):
            status, _, body = await paid_call(tls, srv.port, f"0x1{number}", again)
            assert status == 402, (again, body)
            assert json.loads(body)["error"] == "This mandate was already used."
        # The same payment again is still told apart.
        status, _, body = await paid_call(tls, srv.port, "0x01", token)
        assert json.loads(body)["error"] == "This payment was already used."
        assert runs == [1]
        assert [a for a, _ in state.calls].count("settle") == 1

    run_app(tls, database, url, main, ap2_key=pem, runs=runs)


def test_one_mandate_pays_once_also_at_the_same_moment(tls, database, facilitator):
    url, state = facilitator
    token, pem = mandate_and_key()
    runs = []

    async def main(srv, db, gate):
        found = await asyncio.gather(*[paid_call(tls, srv.port, f"0x2{n}", token) for n in range(6)])
        assert sorted(status for status, _, _ in found) == [200, 402, 402, 402, 402, 402]
        assert runs == [1]
        assert [a for a, _ in state.calls].count("settle") == 1

    run_app(tls, database, url, main, ap2_key=pem, runs=runs)


def test_payments_without_a_mandate_do_not_collide(tls, database, facilitator):
    url, _ = facilitator
    runs = []

    async def main(srv, db, gate):
        for nonce in ("0x01", "0x02"):
            assert (await call(tls, srv.port, "/paid/answer", payment(nonce=nonce)))[0] == 200

    run_app(tls, database, url, main, runs=runs)


@pytest.mark.parametrize("url", [
    "http://facilitator.example", "http://10.0.0.1:8080", "http://127.0.0.1@evil.example",
    "http://localhost.evil.example", "http://0.0.0.0", "file:///etc/passwd", "https://",
])
def test_a_facilitator_over_plain_http_is_refused(url):
    with pytest.raises(ValueError):
        x402.Facilitator(url)


@pytest.mark.parametrize("url", [
    "https://facilitator.example", "http://127.0.0.1:9", "http://localhost:9", "http://[::1]:9",
])
def test_https_and_loopback_are_accepted(url):
    x402.Facilitator(url)


def test_a_redirect_to_plain_http_elsewhere_is_not_followed():
    seen = []

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            self.send_response(302)
            # 0.0.0.0 reaches this server too, and is not a loopback address.
            self.send_header("Location", f"http://0.0.0.0:{self.server.server_address[1]}/ok")
            self.send_header("Content-Length", "0")
            self.end_headers()

        def do_GET(self):
            seen.append(self.path)
            self.send_response(200)
            self.send_header("Content-Length", "16")
            self.end_headers()
            self.wfile.write(b'{"success":true}')

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        facilitator = x402.Facilitator(f"http://127.0.0.1:{server.server_address[1]}")
        with pytest.raises(Unavailable):
            asyncio.run(facilitator.settle({}))
        assert seen == []
    finally:
        server.shutdown()
        server.server_close()


def failing_status(gate, times):
    """`gate._status` that fails the first `times` writes of `settled`."""
    write, tries = gate._status, []

    async def status_of(receipt_id, status):
        if status == "settled":
            tries.append(receipt_id)
            if len(tries) <= times:
                raise Contended("no connection")
        await write(receipt_id, status)

    gate._status = status_of
    return tries


@pytest.fixture
def no_waits(monkeypatch):
    from vector2.payments import gate

    monkeypatch.setattr(gate, "RECORD_WAITS", (0, 0, 0), raising=False)


def test_a_failed_write_after_settle_is_tried_again(tls, database, facilitator, no_waits):
    url, state = facilitator
    runs = []

    async def main(srv, db, gate):
        tries = failing_status(gate, 2)
        assert (await call(tls, srv.port, "/paid/answer", payment(nonce="0x41")))[0] == 200
        assert len(tries) == 3
        assert await rows_of(db, "SELECT status FROM payment_receipts") == [{"status": "settled"}]
        assert [a for a, _ in state.calls] == ["verify", "settle"]

    run_app(tls, database, url, main, runs=runs)


def test_a_claim_that_cannot_be_finished_stays_to_be_found(tls, database, facilitator, no_waits, caplog):
    url, state = facilitator
    runs = []

    async def main(srv, db, gate):
        tries = failing_status(gate, 99)
        with caplog.at_level(logging.ERROR, logger="vector2.payments.gate"):
            status, headers, _ = await call(tls, srv.port, "/paid/answer", payment(nonce="0x42"))
        assert status == 200 and "payment-response" in headers
        assert len(tries) == 4
        assert await rows_of(db, "SELECT status FROM payment_receipts") == [{"status": "settling"}]
        assert tries[0] in caplog.text and "0xFAKETX" in caplog.text
        # The documented query finds it, and the documented statement finishes it.
        find, finish = re.findall(r"```sql\n((?:SELECT id, tenant|UPDATE payment_receipts).*?)```", DOC, re.S)
        await db._run("UPDATE payment_receipts SET created_at = '2000-01-01T00:00:00+00:00'", [])
        assert [row["id"] for row in await rows_of(db, find)] == [tries[0]]
        await db._run(finish.replace("<id>", tries[0]), [])
        assert await rows_of(db, "SELECT status FROM payment_receipts") == [{"status": "settled"}]
        assert (await call(tls, srv.port, "/paid/answer", payment(nonce="0x42")))[0] == 402
        assert [a for a, _ in state.calls].count("settle") == 1

    run_app(tls, database, url, main, runs=runs)


DOC = (Path(__file__).parent.parent / "docs/dev/payments.md").read_text(encoding="utf-8")

OLD_TABLE = """CREATE TABLE payment_receipts (
  id text NOT NULL, network text NOT NULL, asset text NOT NULL, operation text NOT NULL,
  payer text NOT NULL, amount text NOT NULL, status text NOT NULL, created_at text NOT NULL,
  expires_at text NOT NULL, CONSTRAINT payment_receipts_pkey PRIMARY KEY (id))"""


def test_an_old_table_works_after_the_documented_sql(database):
    from vector2.config.settings import Config
    from vector2.data.db import open_db
    from vector2.core.osfs import selector_loop_factory

    upgrade = re.search(r"<!-- upgrade-sql -->\n```sql\n(.*?)```", DOC, re.S).group(1)

    async def run():
        async with open_db(Config({"database": database}).database) as db:
            await db._run(OLD_TABLE, [])
            for statement in upgrade.strip().split(";")[:-1]:
                await db._run(statement, [])
            row = dict(network="n", asset="a", operation="o", payer="p", amount="1", status="claimed",
                       created_at="t", expires_at="t", tenant="default", mandate="m")
            await db.add(PaymentReceipt(id="1", **row))
            with pytest.raises(Exception, match="(?i)exists|unique|already|mandate"):
                await db.add(PaymentReceipt(id="2", **row))

    asyncio.run(run(), loop_factory=selector_loop_factory())


def test_the_migrations_make_the_table():
    assert "vector2.payments.stored" in FRAMEWORK_MODELS


def test_the_documented_upgrade_with_migrations_keeps_the_rows(database, tmp_path, monkeypatch):
    from test_migrate import _approval, _project
    from vector2.core.errors import CliError
    from vector2.core.osfs import selector_loop_factory
    from vector2.data.db import open_db
    from vector2.data.migrate import run

    put_aside = re.search(r"```sql\n(CREATE TABLE payment_receipts_keep.*?)```", DOC, re.S).group(1)
    put_back = re.search(r"<!-- restore-sql -->\n```sql\n(.*?)```", DOC, re.S).group(1)

    async def rows(db, sql):
        for statement in sql.strip().split(";")[:-1]:
            await db._run(statement, [])

    monkeypatch.setattr(sys, "path", list(sys.path))

    async def main():
        app = _project(tmp_path, database)
        await run(app, tmp_path, "dev")
        catalog = sys.modules["vector2.data.migrate.catalog"]
        monkeypatch.setattr(catalog, "FRAMEWORK_MODELS", ("vector2.payments.stored",))
        async with open_db(app._config.database) as db:
            await db._run(OLD_TABLE, [])
            await db._run("INSERT INTO payment_receipts VALUES "
                          "('1', 'n', 'a', 'o', 'p', '1', 'settled', 't', 't')", [])
            with pytest.raises(CliError, match="drift"):
                await run(app, tmp_path, "generate")
            await rows(db, put_aside)
            await run(app, tmp_path, "generate")
            # As a release database: a reviewed plan.
            app._config.flavor = "release"
            token = await _approval(app, tmp_path, "apply")
            await run(app, tmp_path, "apply", approve=token)
            await rows(db, put_back)
            assert [row["id"] for row in await rows_of(db, "SELECT id, mandate FROM payment_receipts")] == ["1"]
            assert "Models match" in await run(app, tmp_path, "status")

    try:
        asyncio.run(main(), loop_factory=selector_loop_factory())
    finally:
        for name in ("store_app",):
            sys.modules.pop(name, None)


def test_the_documented_upgrade_of_the_audit_log_keeps_the_chain(database, tmp_path, monkeypatch):
    from test_migrate import _project
    from vector2.core.errors import CliError
    from vector2.core.osfs import selector_loop_factory
    from vector2.data import audit
    from vector2.data.db import open_db
    from vector2.data.migrate import run

    page = (Path(__file__).parents[1] / "docs/dev/upgrade-to-1-0.md").read_text(encoding="utf-8")
    put_aside = re.search(r"```sql\n(CREATE TABLE audit_rows_keep.*?)```", page, re.S).group(1)
    put_back = re.search(r"<!-- restore-audit -->\n```sql\n(.*?)```", page, re.S).group(1)

    async def rows(db, sql):
        for statement in sql.strip().split(";")[:-1]:
            await db._run(statement, [])

    async def write(db, target):
        await audit.record(db, tenant="acme", actor="ann", action="order.cancel", target=target, detail={})

    monkeypatch.setattr(sys, "path", list(sys.path))

    async def main():
        app = _project(tmp_path, database)
        await run(app, tmp_path, "dev")
        monkeypatch.setattr(sys.modules["vector2.data.migrate.catalog"], "FRAMEWORK_MODELS", ("vector2.data.audit",))
        async with open_db(app._config.database) as db:
            await db.create_tables(audit.AuditRow)
            for target in ("order:1", "order:2", "order:3"):
                await write(db, target)
            with pytest.raises(CliError, match="drift"):
                await run(app, tmp_path, "generate")
            await rows(db, put_aside)
            await run(app, tmp_path, "generate")
            await run(app, tmp_path, "apply")
            await rows(db, put_back)
            await write(db, "order:4")
            assert await audit.verify(db, "acme") is None
            kept = await rows_of(db, "SELECT target FROM audit_rows ORDER BY seq")
            assert [row["target"] for row in kept] == ["order:1", "order:2", "order:3", "order:4"]
            assert "Models match" in await run(app, tmp_path, "status")

    try:
        asyncio.run(main(), loop_factory=selector_loop_factory())
    finally:
        sys.modules.pop("store_app", None)


def test_a_claim_that_is_gone_before_settle_is_not_charged(tls, database, facilitator):
    url, state = facilitator
    runs = []

    async def main(srv, db, gate):
        write = gate._status

        async def gone(receipt_id, status):
            await db._run("DELETE FROM payment_receipts", [])
            await write(receipt_id, status)

        gate._status = gone
        status, _, body = await call(tls, srv.port, "/paid/answer", payment(nonce="0x51"))
        assert status == 503 and b'"answer":42' not in body
        assert [a for a, _ in state.calls] == ["verify"]

    run_app(tls, database, url, main, runs=runs)


@pytest.mark.parametrize("stop", ["cancel", "time"])
def test_a_write_that_is_stopped_still_leaves_a_log_line(monkeypatch, caplog, stop):
    from vector2.payments import gate as module

    monkeypatch.setattr(module, "RECORD_WAITS", (60,))
    if stop == "time":
        monkeypatch.setattr(module, "RECORD_SECONDS", 0.05)
    gate = PaymentGate(facilitator="http://127.0.0.1:9", network=NET, asset=ASSET, pay_to=PAY_TO)

    async def broken(*args):
        raise Contended("no connection")

    gate._status = gate._log = broken

    async def main():
        task = asyncio.create_task(gate._record("abc", "settled", "payment.served", "p", "o", 1, "settled", "0xTX"))
        await asyncio.sleep(0.02)
        if stop == "cancel":
            task.cancel()
            with pytest.raises(asyncio.CancelledError):
                await task
        else:
            await task

    asyncio.run(main())
    assert "payment abc: the status 'settled' could not be written (transaction '0xTX')" in caplog.text
    assert "the audit row 'payment.served' is missing" in caplog.text


def test_the_gate_accepts_its_own_test_address():
    PaymentGate(facilitator="http://127.0.0.1:9", network=NET, asset=ASSET, pay_to=PAY_TO)
