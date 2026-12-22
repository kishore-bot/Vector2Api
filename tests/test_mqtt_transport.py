"""The paho transport: manual QoS 1 acknowledgement, keys, password handling, and bounded reconnects.

Most tests use a fake client, so they run without paho installed. The real broker test runs only
when VECTOR_TEST_MQTT_URL is set, for example mqtts://user@broker.example.test:8883.
"""

import asyncio
import os
from types import SimpleNamespace
from urllib.parse import urlparse

import pytest

from vector2.config.secret import Secret
from vector2.core.errors import StartupError, Unavailable
from vector2.mqtt.settings import MqttSettings
from vector2.mqtt.transport import MAX_RECONNECTS, KEY_PROPERTY, PahoTransport


def _ok():
    return SimpleNamespace(is_failure=False)


def _refused():
    return SimpleNamespace(is_failure=True)


class FakeClient:
    """Records calls. Runs callbacks synchronously, the way paho's network thread would."""

    def __init__(self, settings):
        self.calls = []
        self.published = []
        self.acks = []
        self.subscriptions = []
        self.publish_reason = None  # None means PUBACK with success
        self.on_connect = self.on_message = self.on_publish = self.on_disconnect = None

    def tls_set(self, ca_certs=None):
        self.calls.append(("tls", ca_certs))

    def username_pw_set(self, username, password):
        self.calls.append(("auth", username, password))

    def reconnect_delay_set(self, **options):
        self.calls.append(("backoff", options))

    def connect_async(self, host, port, keepalive, clean_start=False, properties=None):
        self.calls.append(("connect_async", host, port, clean_start))
        self.connect_properties = properties
        self.on_connect(self, None, {}, _ok(), None)
        return 0

    def loop_start(self):
        self.calls.append(("loop_start",))

    def subscribe(self, topic, qos):
        self.subscriptions.append((topic, qos))
        return (0, len(self.subscriptions))

    def publish(self, topic, payload, qos=1, properties=None):
        mid = len(self.published) + 1
        self.published.append((topic, payload, properties))
        info = SimpleNamespace(rc=0, mid=mid)
        self.on_publish(self, None, mid, self.publish_reason or _ok(), None)
        return info

    def ack(self, mid, qos):
        self.acks.append((mid, qos))
        return 0

    def disconnect(self):
        self.calls.append(("disconnect",))

    def loop_stop(self):
        self.calls.append(("loop_stop",))

    def deliver(self, topic, payload, mid, key=None):
        props = SimpleNamespace(UserProperty=[(KEY_PROPERTY, key)] if key else [])
        self.on_message(self, None, SimpleNamespace(topic=topic, payload=payload, mid=mid, properties=props))


def settings(**overrides):
    values = {"tls": True, "host": "broker.example.test", "port": 8883, "username": "user",
              "password": Secret("not-a-real-password")} | overrides
    return MqttSettings(**values)


async def started(**overrides):
    client = FakeClient(None)
    transport = PahoTransport(settings(**overrides), client_factory=lambda _: client)
    await transport.connect()
    return transport, client


async def test_the_password_is_sent_only_to_the_client_and_only_over_tls():
    transport, client = await started()
    assert ("tls", None) in client.calls
    assert ("auth", "user", "not-a-real-password") in client.calls
    assert ("connect_async", "broker.example.test", 8883, False) in client.calls
    assert ("loop_start",) in client.calls
    await transport.close()


async def test_publish_returns_only_after_puback_and_carries_the_key():
    transport, client = await started()
    await transport.publish("vector/blue/x", b"hello", 1, key="outbox-1")
    [(topic, payload, props)] = client.published
    assert (topic, payload) == ("vector/blue/x", b"hello")
    assert props.UserProperty == [(KEY_PROPERTY, "outbox-1")]
    await transport.close()


async def test_a_broker_rejection_of_a_publish_is_an_error_not_a_success():
    transport, client = await started()
    client.publish_reason = _refused()
    with pytest.raises(Unavailable):
        await transport.publish("vector/blue/x", b"hello", 1)
    await transport.close()


async def test_a_message_is_not_acknowledged_on_receipt_but_only_by_ack():
    transport, client = await started()
    client.deliver("vector/blue/x", b"one", mid=7, key="sender-key-1")
    await asyncio.sleep(0)
    assert client.acks == []
    message = await anext(transport.messages())
    assert message.key == "sender-key-1"
    assert message.packet_id == 7
    await transport.ack(message)
    assert client.acks == [(7, 1)]
    await transport.close()


async def test_without_a_key_property_each_copy_gets_its_own_key_and_never_the_packet_id():
    # Identical payloads on one topic are common (telemetry, "on"/"off"); none may be dropped as duplicates.
    transport, client = await started()
    client.deliver("vector/blue/x", b"on", mid=3)
    client.deliver("vector/blue/x", b"on", mid=3)
    await asyncio.sleep(0)
    first = await anext(transport.messages())
    second = await anext(transport.messages())
    assert first.key != second.key
    assert first.key != "3" and second.key != "3"
    assert first.packet_id == 3
    await transport.close()


async def test_a_standalone_transport_refuses_a_password_over_plaintext():
    transport = PahoTransport(settings(tls=False), client_factory=lambda _: FakeClient(None))
    with pytest.raises(StartupError):
        await transport.connect()


async def test_reconnects_are_bounded_and_then_the_inbox_stops_with_an_error():
    transport, client = await started()
    for _ in range(MAX_RECONNECTS + 1):
        client.on_disconnect(client, None, {}, _refused(), None)
    await asyncio.sleep(0)
    with pytest.raises(Unavailable):
        async for _ in transport.messages():
            pass
    await transport.close()


async def test_subscriptions_are_made_on_each_successful_connect():
    transport, client = await started()
    await transport.subscribe("vector/blue/#", 1)
    client.on_connect(client, None, {}, _ok(), None)
    assert client.subscriptions == [("vector/blue/#", 1), ("vector/blue/#", 1)]
    await transport.close()


async def test_the_real_broker_round_trip_when_a_url_is_given():
    url = os.environ.get("VECTOR_TEST_MQTT_URL")
    if not url:
        pytest.skip("set VECTOR_TEST_MQTT_URL to run the real broker check")
    pytest.importorskip("paho.mqtt.client")
    parsed = urlparse(url)
    real = MqttSettings(tls=parsed.scheme == "mqtts", host=parsed.hostname, port=parsed.port or 8883)
    transport = PahoTransport(real)
    await transport.connect()
    await transport.subscribe("vector2-test/#", 1)
    await transport.publish("vector2-test/one", b"hello", 1, key="test-key")
    message = await asyncio.wait_for(anext(transport.messages()), 10)
    assert message.payload == b"hello"
    await transport.ack(message)
    await transport.close()
