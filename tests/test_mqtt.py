"""MQTT 5 bridge tests against an in-memory fake broker. No real broker is needed.

The fake broker keeps unacknowledged messages across a "restart" the way a
persistent MQTT 5 session does. The load test (10,000 messages with a crash in
the middle) runs only when VECTOR_TEST_MQTT_LOAD=1. A real-broker test is not
written here; the paho transport has its own tests in test_mqtt_transport.py.
"""

import collections
import os

import pytest

from vector2.core.errors import Invalid, StartupError
from vector2.mqtt import (
    MemoryStore, MqttBridge, MqttMessage, MqttRelay, MqttSettings, PostgresStore, check_transport,
    full_topic, matches, schema_statements, subscription, tenant_of,
)
from vector2.mqtt.transport import Inbound


class Crash(BaseException):
    """Stands in for a worker dying. The bridge catches Exception only, so this escapes."""


class FakeBroker:
    def __init__(self):
        self.pending = collections.deque()
        self.unacked: dict[str, Inbound] = {}
        self.published: list[tuple[str, bytes]] = []
        self.fail_publishes = 0
        self.subscriptions: list[str] = []
        self._seq = 0

    def offer(self, topic: str, payload: bytes) -> None:
        self._seq += 1
        self.pending.append(Inbound(topic, payload, str(self._seq)))


class FakeTransport:
    def __init__(self, broker: FakeBroker):
        self.broker = broker

    async def connect(self):
        return None

    async def subscribe(self, topic_filter, qos):
        assert qos == 1
        self.broker.subscriptions.append(topic_filter)

    async def publish(self, topic, payload, qos, *, key=None):
        assert qos == 1
        if self.broker.fail_publishes:
            self.broker.fail_publishes -= 1
            raise ConnectionError("broker away")
        self.broker.published.append((topic, payload))

    async def messages(self):
        # Unacknowledged messages come back first, as they would on a resumed session.
        for message in list(self.broker.unacked.values()):
            yield message
        while self.broker.pending:
            message = self.broker.pending.popleft()
            self.broker.unacked[message.key] = message
            yield message

    async def ack(self, message):
        self.broker.unacked.pop(message.key, None)

    async def close(self):
        return None


def settings(**overrides):
    values = {"tls": True, "host": "broker.example.test", "port": 8883} | overrides
    return MqttSettings(**values)


def bridge(store, broker, routes=(), *, tenants=("blue",), release=False):
    return MqttBridge(store, FakeTransport(broker), settings(), tenants=tenants,
                      routes=routes, release=release)


# Topics and tenant prefixes

def test_topic_names_refuse_wildcards_and_bad_tenants():
    assert full_topic("blue", "sensors/temp") == "vector/blue/sensors/temp"
    for rest in ["sensors/+", "sensors/#", "a//b", "/a", "a/", "", "a\x00b"]:
        with pytest.raises(Invalid):
            full_topic("blue", rest)
    for tenant in ["Blue", "blue/x", "a+", "#", "", "a b", "x" * 64]:
        with pytest.raises(Invalid):
            full_topic(tenant, "t")


def test_a_tenant_subscribes_only_under_its_own_prefix():
    assert subscription("blue") == "vector/blue/#"
    assert tenant_of("vector/blue/a/b") == ("blue", "a/b")
    assert tenant_of("vector/blue-evil/a") == ("blue-evil", "a")
    assert tenant_of("other/blue/a") is None
    assert tenant_of("vector/blue") is None


def test_filter_matching_follows_mqtt_rules():
    assert matches("a/+/c", "a/b/c")
    assert matches("a/#", "a")
    assert matches("a/#", "a/b/c")
    assert not matches("a/+", "a/b/c")
    assert not matches("a/b", "a")
    assert not matches("a/b/c", "a/b")


# TLS and credentials

def test_release_requires_tls():
    with pytest.raises(StartupError):
        check_transport(settings(tls=False), release=True)
    check_transport(settings(tls=False), release=False)


def test_password_is_refused_without_tls():
    from vector2.config.secret import Secret
    with pytest.raises(StartupError):
        check_transport(settings(tls=False, password=Secret("x")), release=False)


# Publishing

async def test_publish_is_refused_for_other_tenants_and_wildcards():
    store, broker = MemoryStore(), FakeBroker()
    app = bridge(store, broker)
    with pytest.raises(Invalid):
        await app.publish("green", "x", b"1")
    with pytest.raises(Invalid):
        await app.publish("blue", "x/#", b"1")
    with pytest.raises(Invalid):
        await app.publish("blue", "x", "not bytes")  # type: ignore[arg-type]
    with pytest.raises(Invalid):
        await app.publish("blue", "x", b"0" * (262_144 + 1))


async def test_outbound_waits_for_puback_then_clears():
    store, broker = MemoryStore(), FakeBroker()
    app = bridge(store, broker)
    await app.publish("blue", "t/1", b"one", key="k1")
    broker.fail_publishes = 1
    assert await app.drain() == 0
    assert broker.published == []
    assert await app.drain() == 1
    assert broker.published == [("vector/blue/t/1", b"one")]
    assert await store.outbox_pending(10) == []


async def test_relay_sends_through_the_outbox_once_per_event_id():
    store, broker = MemoryStore(), FakeBroker()
    relay = MqttRelay(bridge(store, broker))
    await relay.send("evt-1", MqttMessage("blue", "t", b"x"))
    await relay.send("evt-1", MqttMessage("blue", "t", b"x"))
    with pytest.raises(Invalid):
        await relay.send("evt-2", {"not": "a message"})
    await bridge_drain(store, broker)
    assert broker.published == [("vector/blue/t", b"x")]


async def bridge_drain(store, broker):
    app = bridge(store, broker)
    while await app.drain():
        pass


# Inbound routing and dedupe

async def test_inbound_is_routed_by_tenant_and_foreign_topics_are_dropped():
    store, broker = MemoryStore(), FakeBroker()
    seen = []

    async def handler(tenant, rest, payload):
        seen.append((tenant, rest, payload))

    app = bridge(store, broker, routes=[("sensors/#", handler)])
    broker.offer("vector/blue/sensors/t1", b"20")
    broker.offer("vector/green/sensors/t1", b"30")  # other tenant, not subscribed here
    broker.offer("other/blue/sensors/t1", b"40")     # outside the app prefix
    await app.start()
    await app.run()
    assert seen == [("blue", "sensors/t1", b"20")]
    assert broker.unacked == {}
    assert broker.subscriptions == ["vector/blue/#"]


async def test_redelivered_message_runs_the_handler_once():
    store, broker = MemoryStore(), FakeBroker()
    calls = []

    async def handler(tenant, rest, payload):
        calls.append(payload)

    app = bridge(store, broker, routes=[("#", handler)])
    broker.offer("vector/blue/x", b"a")
    message = Inbound("vector/blue/x", b"a", "same-key")
    await app._receive(message)
    await app._receive(message)  # broker resends the same packet
    assert calls == [b"a"]


async def test_handler_failure_is_retried_and_then_dead_lettered():
    store, broker = MemoryStore(), FakeBroker()
    attempts = []

    async def handler(tenant, rest, payload):
        attempts.append(1)
        raise RuntimeError("database down")

    app = bridge(store, broker, routes=[("#", handler)])
    message = Inbound("vector/blue/x", b"a", "k")
    await app._receive(message)
    await app.replay()
    assert len(attempts) == 20  # MAX_ATTEMPTS
    assert await store.inbound_state("blue", "k") == "dead"
    assert "k" not in broker.unacked and broker.unacked == {}


# Durability across a worker restart

async def restart_test(store, total, crash_at):
    broker = FakeBroker()
    handled = collections.Counter()

    async def record(tenant, rest, payload):
        handled[payload] += 1

    for index in range(total):
        broker.offer("vector/blue/load", f"m{index}".encode())

    seen = 0

    async def crashing(tenant, rest, payload):
        nonlocal seen
        seen += 1
        if seen == crash_at:
            raise Crash()
        await record(tenant, rest, payload)

    first = bridge(store, broker, routes=[("#", crashing)])
    with pytest.raises(Crash):
        await first.run()

    second = bridge(store, broker, routes=[("#", record)])
    await second.start()  # finishes the stored row, then resumes the session
    await second.run()
    return handled, broker


async def test_restart_keeps_every_message_once():
    handled, broker = await restart_test(MemoryStore(), total=300, crash_at=150)
    assert len(handled) == 300
    assert set(handled.values()) == {1}
    assert broker.unacked == {}


@pytest.mark.skipif(os.environ.get("VECTOR_TEST_MQTT_LOAD") != "1",
                    reason="set VECTOR_TEST_MQTT_LOAD=1 to run the 10,000 message test")
async def test_ten_thousand_messages_survive_a_worker_restart():
    handled, broker = await restart_test(MemoryStore(), total=10_000, crash_at=5_000)
    assert len(handled) == 10_000
    assert set(handled.values()) == {1}
    assert broker.unacked == {}


# Schema

def test_schema_has_both_tables_with_tenant_and_state():
    statements = schema_statements()
    assert statements[0].startswith("CREATE TABLE mqtt_outbox")
    inbox = statements[1]
    assert inbox.startswith("CREATE TABLE mqtt_inbox")
    assert "UNIQUE (tenant_id, message_key)" in inbox
    assert "state IN ('pending', 'done', 'dead')" in inbox
    assert "octet_length(payload_b64) <= 349528" in inbox


async def test_postgres_store_keeps_messages_across_restart(database):
    from vector2.config.settings import Config
    from vector2.data.db import open_db

    async with open_db(Config({"database": database}).database) as db:
        for statement in schema_statements():
            await db._run(statement, [], internal=True)
        handled, broker = await restart_test(PostgresStore(db), total=300, crash_at=150)
        assert len(handled) == 300
        assert set(handled.values()) == {1}


@pytest.mark.skipif(os.environ.get("VECTOR_TEST_MQTT_LOAD") != "1",
                    reason="set VECTOR_TEST_MQTT_LOAD=1 to run the 10,000 message test")
async def test_ten_thousand_messages_survive_restart_in_postgres(database):
    from vector2.config.settings import Config
    from vector2.data.db import open_db

    async with open_db(Config({"database": database}).database) as db:
        for statement in schema_statements():
            await db._run(statement, [], internal=True)
        handled, broker = await restart_test(PostgresStore(db), total=10_000, crash_at=5_000)
        assert len(handled) == 10_000
        assert set(handled.values()) == {1}
