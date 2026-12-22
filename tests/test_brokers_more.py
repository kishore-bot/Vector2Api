"""Kafka, RabbitMQ and NATS adapters, Redis reclaim, with fakes. Real servers run only when their env var is set.

The fakes cover the adapter logic (offsets, delivery tags, bounded maps, Redis reclaim replies).
The libraries themselves (aiokafka, aio-pika, nats-py) are needed only by the tests that say so.
"""

import asyncio
import os
from types import SimpleNamespace
from uuid import uuid4

import pytest

from vector2.background.brokers import (
    KafkaBroker, NatsBroker, RabbitBroker, RedisStreams, commit_point,
)
from vector2.core.errors import Invalid, Overloaded


class FakeRedis:
    def __init__(self, reply):
        self.reply = reply
        self.calls = []

    async def xgroup_create(self, topic, group, id="0", mkstream=True):
        return True

    async def xautoclaim(self, name, groupname, consumername, min_idle_time, start_id="0-0", count=None):
        self.calls.append((name, groupname, consumername, min_idle_time, start_id, count))
        return self.reply


def _entry(entry_id, payload):
    return (entry_id.encode(), {b"payload": payload, b"headers": b'{"k":"v"}'})


async def test_redis_reclaim_reads_the_two_and_three_element_replies_and_moves_the_cursor():
    three = [b"5-0", [_entry("4-0", b"stuck")], [b"9-0"]]  # Redis 7: next cursor, entries, deleted IDs
    client = FakeRedis(three)
    broker = RedisStreams(client)
    messages = await broker.reclaim("orders", "billing", min_idle_ms=60_000, limit=5)
    assert [m.payload for m in messages] == [b"stuck"]
    assert messages[0].headers == {"k": "v"}
    assert client.calls[0][3:] == (60_000, "0-0", 5)

    client.reply = [b"0-0", []]  # Redis 6.2: two elements only
    assert await broker.reclaim("orders", "billing", min_idle_ms=60_000) == []
    assert client.calls[1][4] == "5-0"  # the cursor from the first reply is used next time


async def test_redis_reclaim_refuses_tiny_idle_times_and_bad_limits():
    broker = RedisStreams(FakeRedis([b"0-0", []]))
    with pytest.raises(Invalid):
        await broker.reclaim("orders", "billing", min_idle_ms=10)
    with pytest.raises(Invalid):
        await broker.reclaim("orders", "billing", limit=0)


def test_kafka_commit_never_passes_an_open_message():
    assert commit_point({5, 7}, 7) == 5          # 6 was acked, 5 is still open: stay at 5
    assert commit_point({7}, 7) == 7             # 5 and 6 acked, 7 still open
    assert commit_point(set(), 7) == 8           # everything read is acked
    assert commit_point(set(), None) is None     # nothing read yet


class FakeConsumer:
    def __init__(self):
        self.started = False
        self.commits = []

    async def start(self):
        self.started = True

    async def commit(self, offsets):
        self.commits.append(offsets)


async def test_kafka_refuses_an_ack_for_a_message_the_group_never_read():
    broker = KafkaBroker(producer=None, consumer_factory=lambda topic, group: FakeConsumer())
    with pytest.raises(Invalid):
        await broker.ack("orders", "billing", "0:3")
    with pytest.raises(Invalid):
        await broker.ack("orders", "billing", "not-an-id")


async def test_kafka_reads_partition_and_offset_as_the_message_id():
    record = SimpleNamespace(partition=2, offset=41, value=b"hi", headers=[("k", b"v")])

    class Consumer(FakeConsumer):
        async def getmany(self, max_records, timeout_ms):
            return {("orders", 2): [record]}

    broker = KafkaBroker(producer=None, consumer_factory=lambda topic, group: Consumer())
    [message] = await broker.consume("orders", "billing")
    assert message.id == "2:41"
    assert message.headers == {"k": "v"}


class FakeRabbitMessage:
    def __init__(self, message_id, body):
        self.message_id = message_id
        self.body = body
        self.headers = {}
        self.acked = False

    async def ack(self):
        self.acked = True


class FakeRabbitQueue:
    def __init__(self, items):
        self.items = list(items)

    async def bind(self, exchange):
        return None

    async def get(self, no_ack=False, fail=False):
        return self.items.pop(0) if self.items else None


async def test_rabbit_acks_only_messages_its_own_channel_delivered():
    broker = RabbitBroker(channel=None, max_inflight=2)
    queue = FakeRabbitQueue([FakeRabbitMessage("m1", b"a"), FakeRabbitMessage("m2", b"b")])
    broker._queues[("orders", "billing")] = queue
    messages = await broker.consume("orders", "billing", limit=2)
    assert [m.id for m in messages] == ["m1", "m2"]
    await broker.ack("orders", "billing", "m1")
    with pytest.raises(Invalid):
        await broker.ack("orders", "billing", "m1")  # a second ack has nothing to act on
    with pytest.raises(Invalid):
        await broker.ack("orders", "billing", "unknown")


async def test_rabbit_fetches_only_the_room_left_under_its_bound():
    broker = RabbitBroker(channel=None, max_inflight=1)
    queue = FakeRabbitQueue([FakeRabbitMessage("m1", b"a"), FakeRabbitMessage("m2", b"b")])
    broker._queues[("orders", "billing")] = queue
    [first] = await broker.consume("orders", "billing", limit=2)
    assert first.id == "m1"
    assert len(queue.items) == 1  # m2 was not taken off the queue, so it is not stranded unacknowledged
    with pytest.raises(Overloaded):
        await broker.consume("orders", "billing", limit=2)
    await broker.ack("orders", "billing", "m1")
    [second] = await broker.consume("orders", "billing", limit=2)
    assert second.id == "m2"


class FakeFetchItem:
    def __init__(self, seq, data):
        self.data = data
        self.header = {}
        self.metadata = SimpleNamespace(sequence=SimpleNamespace(stream=seq))
        self.acked = False

    async def ack(self):
        self.acked = True


class FakePull:
    def __init__(self, items=None, error=None):
        self.items = items or []
        self.error = error

    async def fetch(self, batch, timeout):
        if self.error is not None:
            raise self.error
        return self.items[:batch]


class FakeJetStream:
    def __init__(self, pull):
        self.pull = pull
        self.streams = []

    async def add_stream(self, name, subjects):
        self.streams.append((name, subjects))

    async def pull_subscribe(self, subject, durable, stream):
        return self.pull


async def test_nats_reads_stream_sequence_as_the_id_and_acks_per_message():
    item = FakeFetchItem(12, b"hello")
    broker = NatsBroker(FakeJetStream(FakePull([item])))
    [message] = await broker.consume("orders.created", "billing")
    assert (message.id, message.payload) == ("12", b"hello")
    await broker.ack("orders.created", "billing", "12")
    assert item.acked
    with pytest.raises(Invalid):
        await broker.ack("orders.created", "billing", "12")


async def test_nats_an_empty_fetch_is_not_an_error():
    broker = NatsBroker(FakeJetStream(FakePull(error=asyncio.TimeoutError())))
    assert await broker.consume("orders.created", "billing") == []


async def test_nats_refuses_subjects_with_spaces_before_touching_the_server():
    broker = NatsBroker(FakeJetStream(FakePull()))
    with pytest.raises(Invalid):
        await broker.publish("orders created", b"x")


async def _first_message(broker, topic: str, group: str):
    """Poll until the group reads one message. The first read of a group joins it (Kafka) or
    declares its queue (RabbitMQ, which only keeps messages published after that), and it may
    return nothing while that happens."""
    for _ in range(60):
        messages = await broker.consume(topic, group, limit=1)
        if messages:
            return messages[0]
        await asyncio.sleep(0.5)
    raise AssertionError("no message read in 30 seconds")


async def test_kafka_real_round_trip_when_a_server_is_given():
    servers = os.environ.get("VECTOR_TEST_KAFKA_URL")
    if not servers:
        pytest.skip("set VECTOR_TEST_KAFKA_URL to run the Kafka check")
    pytest.importorskip("aiokafka")
    broker = await KafkaBroker.start(servers)
    topic = f"vector2-test-{uuid4().hex}"
    try:
        await broker.consume(topic, "g1", limit=1)  # join the group first
        await broker.publish(topic, b"hello", {"k": "v"})
        message = await _first_message(broker, topic, "g1")
        assert message.payload == b"hello"
        assert message.headers == {"k": "v"}
        await broker.ack(topic, "g1", message.id)
    finally:
        await broker.close()


async def test_rabbit_real_round_trip_when_a_server_is_given():
    url = os.environ.get("VECTOR_TEST_RABBITMQ_URL")
    if not url:
        pytest.skip("set VECTOR_TEST_RABBITMQ_URL to run the RabbitMQ check")
    pytest.importorskip("aio_pika")
    broker = await RabbitBroker.open(url)
    topic = f"vector2-test-{uuid4().hex}"
    try:
        await broker.consume(topic, "g1", limit=1)  # declare the group's queue before publishing
        await broker.publish(topic, b"hello")
        message = await _first_message(broker, topic, "g1")
        assert message.payload == b"hello"
        await broker.ack(topic, "g1", message.id)
    finally:
        await broker.close()


async def test_nats_real_round_trip_when_a_server_is_given():
    url = os.environ.get("VECTOR_TEST_NATS_URL")
    if not url:
        pytest.skip("set VECTOR_TEST_NATS_URL to run the NATS check")
    pytest.importorskip("nats")
    broker = await NatsBroker.open(url)
    topic = f"vector2.test.{uuid4().hex}"
    try:
        await broker.publish(topic, b"hello")
        [message] = await broker.consume(topic, "g1", limit=1)
        assert message.payload == b"hello"
        await broker.ack(topic, "g1", message.id)
    finally:
        await broker.close()
