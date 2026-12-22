"""Broker port: the in-process fake, the event bridge, and a real Redis Streams adapter when a server is given."""

import json
import os
from dataclasses import dataclass
from uuid import uuid4

import pytest

from vector2.background.brokers import BrokerRelay, MemoryBroker, RedisStreams
from vector2.core.errors import Invalid, Overloaded


async def test_a_group_reads_each_message_once_and_acks_are_recorded():
    broker = MemoryBroker()
    await broker.publish("orders", b"one", {"k": "v"})
    await broker.publish("orders", b"two")
    first = await broker.consume("orders", "billing", limit=1)
    assert [m.payload for m in first] == [b"one"]
    assert first[0].headers == {"k": "v"}
    rest = await broker.consume("orders", "billing", limit=10)
    assert [m.payload for m in rest] == [b"two"]
    assert await broker.consume("orders", "billing") == []
    await broker.ack("orders", "billing", first[0].id)
    assert broker.acked("orders", "billing") == {first[0].id}


async def test_each_group_has_its_own_position():
    broker = MemoryBroker()
    await broker.publish("orders", b"only")
    assert len(await broker.consume("orders", "billing")) == 1
    assert len(await broker.consume("orders", "shipping")) == 1


async def test_a_full_topic_refuses_more_messages():
    broker = MemoryBroker(max_messages=2)
    await broker.publish("t", b"a")
    await broker.publish("t", b"b")
    with pytest.raises(Overloaded):
        await broker.publish("t", b"c")


async def test_bad_arguments_are_refused():
    broker = MemoryBroker()
    with pytest.raises(Invalid):
        await broker.publish("t", "not bytes")
    with pytest.raises(Invalid):
        await broker.publish("t", b"x", {"k": 1})
    with pytest.raises(Invalid):
        await broker.consume("t", "g", limit=0)


@dataclass(frozen=True)
class OrderPlaced:
    order: int


async def test_the_relay_sends_events_with_their_id_for_deduplication():
    broker = MemoryBroker()
    relay = BrokerRelay(broker, "events")
    await relay.send("evt-1", OrderPlaced(order=7))
    [message] = await broker.consume("events", "audit")
    assert json.loads(message.payload) == {"order": 7}
    assert message.headers == {"event-id": "evt-1"}


async def test_redis_streams_round_trip_when_a_server_is_given():
    redis_asyncio = pytest.importorskip("redis.asyncio")
    url = os.environ.get("VECTOR_TEST_REDIS_URL")
    if not url:
        pytest.skip("set VECTOR_TEST_REDIS_URL to a Redis server to run this check")
    broker = RedisStreams(redis_asyncio.from_url(url))
    topic = f"vector2-test-{uuid4().hex}"
    await broker.publish(topic, b"hello", {"k": "v"})
    messages = await broker.consume(topic, "g1")
    assert [m.payload for m in messages] == [b"hello"]
    assert messages[0].headers == {"k": "v"}
    await broker.ack(topic, "g1", messages[0].id)
