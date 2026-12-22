"""Outgoing webhooks on real PostgreSQL: signed deliveries, retries, dead letters, SSRF refusal,
and secrets sealed at rest."""

import json

import pytest

from vector2.background.schema import install
from vector2.background.webhooks_out import (
    SIGNATURE_HEADER, WEBHOOK_RETRIES, deliver_once, publish, sign, subscribe, unsubscribe, verify,
)
from vector2.config.secret import Secret
from vector2.config.settings import Config
from vector2.config.vault import Vault
from vector2.core.errors import Invalid, NotFound
from vector2.data.db import open_db
from vector2.data.migrate.catalog import JOB_DDL, KEYS_TABLE
from vector2.jobs.store import JobStore
from vector2.web.client import Client, Response

SECRET = "whsec_0123456789abcdef"
URL = "https://hooks.example.test/receive"


@pytest.fixture
def vault(tmp_path):
    made = Vault(tmp_path, "dev")
    made.init()
    return made


def _public(host, port, type=None):
    return [(2, 1, 6, "", ("93.184.216.34", port))]


def _private(host, port, type=None):
    return [(2, 1, 6, "", ("127.0.0.1", port))]


def _client(statuses, seen, resolve=_public):
    async def no_sleep(seconds):
        return None

    def transport(target, method, headers, body, timeout, max_bytes):
        seen.append((target, method, dict(headers), body))
        return Response(statuses.pop(0) if statuses else 200, {}, b"")

    return Client(retries=0, resolve=resolve, transport=transport, sleep=no_sleep)


async def _setup(db):
    for sql in (KEYS_TABLE, *JOB_DDL):
        await db._run(sql, [])
    await install(db)
    return JobStore(db)


def test_signature_round_trip_and_tampering():
    body = b'{"order":7}'
    header = sign(SECRET, 1_700_000_000, body)
    assert verify(SECRET, header, body, now=1_700_000_000)
    assert verify(Secret(SECRET), header, body, now=1_700_000_100)
    assert not verify(SECRET, header, b'{"order":8}', now=1_700_000_000)
    assert not verify("another-secret-value", header, body, now=1_700_000_000)


def test_replay_window_is_enforced():
    body = b"{}"
    header = sign(SECRET, 1_700_000_000, body)
    assert not verify(SECRET, header, body, now=1_700_000_000 + 301)
    assert verify(SECRET, header, body, now=1_700_000_000 + 300)
    assert not verify(SECRET, header, body, now=1_700_000_000 - 301)


@pytest.mark.parametrize("header", ["", "t=abc,v1=00", "v1=00", "t=1700000000"])
def test_malformed_headers_are_refused(header):
    assert not verify(SECRET, header, b"{}", now=1_700_000_000)


async def test_publish_then_deliver_sends_a_signed_body(database, vault):
    seen = []
    async with open_db(Config({"database": database}).database) as db:
        store = await _setup(db)
        await subscribe(db, "t1", "order.created", URL, SECRET, vault=vault)
        assert await publish(db, store, "t1", "order.created", {"order": 7}) == 1
        assert await deliver_once(db, store, _client([200], seen), vault=vault) == "done"
    target, method, headers, body = seen[0]
    assert method == "POST"
    assert target.host == "hooks.example.test"
    assert json.loads(body) == {"order": 7}
    assert headers["Vector-Event"] == "order.created"
    assert headers["Vector-Delivery"]
    stamp = int(headers[SIGNATURE_HEADER].split(",")[0].removeprefix("t="))
    assert verify(SECRET, headers[SIGNATURE_HEADER], body, now=stamp)


async def test_the_secret_is_sealed_in_the_database(database, vault):
    async with open_db(Config({"database": database}).database) as db:
        await _setup(db)
        await subscribe(db, "t1", "order.created", URL, SECRET, vault=vault)
        rows, _ = await db._run("SELECT secret FROM vector2_webhook_subscriptions", [])
    stored = rows[0]["secret"]
    assert SECRET not in stored
    assert stored.startswith("v2:")


async def test_a_clear_text_secret_is_never_sent(database, vault):
    seen = []
    async with open_db(Config({"database": database}).database) as db:
        store = await _setup(db)
        subscription = await subscribe(db, "t1", "order.created", URL, SECRET, vault=vault)
        # A row written before sealing: the secret is in clear text.
        await db._run("UPDATE vector2_webhook_subscriptions SET secret = $2 WHERE id = $1",
                      [subscription, SECRET])
        await publish(db, store, "t1", "order.created", {})
        assert await deliver_once(db, store, _client([], seen), vault=vault) == "dead"
        rows, _ = await db._run("SELECT state, last_error FROM vector2_webhook_deliveries", [])
    assert seen == []
    assert rows == [{"state": "dead", "last_error": "the webhook secret cannot be opened"}]


async def test_other_events_and_inactive_subscriptions_get_nothing(database, vault):
    async with open_db(Config({"database": database}).database) as db:
        store = await _setup(db)
        subscription = await subscribe(db, "t1", "order.created", URL, SECRET, vault=vault)
        assert await publish(db, store, "t1", "order.paid", {}) == 0
        await unsubscribe(db, "t1", subscription)
        assert await publish(db, store, "t1", "order.created", {}) == 0
        assert await deliver_once(db, store, _client([], []), vault=vault) is None


async def test_failures_retry_with_backoff_then_dead_letter(database, vault):
    seen = []
    async with open_db(Config({"database": database}).database) as db:
        store = await _setup(db)
        await subscribe(db, "t1", "order.created", URL, SECRET, vault=vault)
        await publish(db, store, "t1", "order.created", {"order": 1})
        states = []
        for number in range(WEBHOOK_RETRIES + 1):
            # The clock moves forward by more than the last backoff each round (the
            # longest is 160 s). The offset grows, so the retry is due by then.
            offset = 4000.0 * (number + 1)
            states.append(await deliver_once(db, store, _client([500] * 10, seen), vault=vault, offset=offset))
        rows, _ = await db._run("SELECT state, attempts, last_status FROM vector2_webhook_deliveries", [])
    assert states == ["pending"] * WEBHOOK_RETRIES + ["dead"]
    assert rows == [{"state": "dead", "attempts": WEBHOOK_RETRIES + 1, "last_status": 500}]


async def test_private_addresses_are_refused_before_any_connection(database, vault):
    seen = []
    async with open_db(Config({"database": database}).database) as db:
        store = await _setup(db)
        await subscribe(db, "t1", "order.created", "https://internal.example.test/hook", SECRET, vault=vault)
        await publish(db, store, "t1", "order.created", {})
        state = await deliver_once(db, store, _client([], seen, resolve=_private), vault=vault)
        rows, _ = await db._run("SELECT state, last_error FROM vector2_webhook_deliveries", [])
    assert seen == []
    assert state == "pending"
    assert rows == [{"state": "pending", "last_error": "OutboundError"}]


async def test_bad_urls_and_short_secrets_are_refused(database, vault):
    async with open_db(Config({"database": database}).database) as db:
        await _setup(db)
        with pytest.raises(Invalid):
            await subscribe(db, "t1", "e", "ftp://hooks.example.test/x", SECRET, vault=vault)
        with pytest.raises(Invalid):
            await subscribe(db, "t1", "e", "https://user:pw@hooks.example.test/x", SECRET, vault=vault)
        with pytest.raises(Invalid):
            await subscribe(db, "t1", "e", URL, "short", vault=vault)
        with pytest.raises(NotFound):
            await unsubscribe(db, "t1", "no-such-subscription")


async def test_deliveries_are_tenant_scoped(database, vault):
    seen = []
    async with open_db(Config({"database": database}).database) as db:
        store = await _setup(db)
        await subscribe(db, "t1", "order.created", URL, SECRET, vault=vault)
        assert await publish(db, store, "t2", "order.created", {}) == 0
        assert await deliver_once(db, store, _client([], seen), vault=vault) is None
    assert seen == []
