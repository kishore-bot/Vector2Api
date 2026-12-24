"""Message broker bridges behind one small port.

`BrokerPort` is what an app uses. `MemoryBroker` is the in-process fake for tests
and local runs. `RedisStreams` is a real adapter and imports `redis` only when it
is used, so it needs the optional extra `brokers-redis`. `BrokerRelay` satisfies
the existing `vector2.events.api.EventRelay` protocol, so events can go to any
broker that has this port.

`KafkaBroker`, `RabbitBroker` and `NatsBroker` take an injected client, so each one can be
tested with a fake. Each one has an async `open` (or `start`) that imports its library only
when called, so the matching optional extra is needed only there: `brokers-kafka`,
`brokers-rabbitmq`, `brokers-nats`. Each adapter keeps a bounded map from message ID to what
`ack` needs. The extras are not in pyproject.toml yet; the owner of that file adds them.
"""

import asyncio
import dataclasses
import hashlib
import json
import re
import threading
import uuid
from collections import defaultdict
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any, Protocol

from vector2.core.errors import Invalid, Overloaded, StartupError

MAX_PAYLOAD = 1024 * 1024
MAX_CURSORS = 1024
MAX_INFLIGHT = 10_000


@dataclass(frozen=True, slots=True)
class Message:
    id: str
    topic: str
    payload: bytes
    headers: Mapping[str, str]


class BrokerPort(Protocol):
    """Publish to a topic. A consumer group reads each message once, then acks it."""

    async def publish(self, topic: str, payload: bytes, headers: Mapping[str, str] | None = None) -> str:
        """Store the message and return its id."""
        ...

    async def consume(self, topic: str, group: str, *, limit: int = 10) -> list[Message]:
        """Return up to `limit` messages this group has not read yet."""
        ...

    async def ack(self, topic: str, group: str, message_id: str) -> None:
        """Mark a read message as handled."""
        ...


def _check(topic: str, payload: bytes, headers: Mapping[str, str] | None) -> dict[str, str]:
    if type(topic) is not str or not 1 <= len(topic) <= 249:
        raise Invalid("a topic must be text of 1 to 249 characters")
    if type(payload) is not bytes or len(payload) > MAX_PAYLOAD:
        raise Invalid("a message payload must be bytes of up to 1 MiB")
    clean = dict(headers or {})
    if any(type(key) is not str or type(value) is not str for key, value in clean.items()):
        raise Invalid("message headers must be text to text")
    return clean


class MemoryBroker:
    """Keeps messages in memory with a fixed bound. Only for tests and local runs."""

    def __init__(self, *, max_messages: int = 10_000):
        if not 1 <= max_messages <= 1_000_000:
            raise Invalid("max_messages must be between 1 and 1000000")
        self._max = max_messages
        self._topics: dict[str, list[Message]] = defaultdict(list)
        self._next: dict[tuple[str, str], int] = defaultdict(int)
        self._acked: dict[tuple[str, str], set[str]] = defaultdict(set)
        self._lock = threading.Lock()

    async def publish(self, topic: str, payload: bytes, headers: Mapping[str, str] | None = None) -> str:
        clean = _check(topic, payload, headers)
        with self._lock:
            log = self._topics[topic]
            if len(log) >= self._max:
                raise Overloaded(f"topic {topic} is full, {self._max} messages")
            message = Message(str(len(log) + 1), topic, payload, clean)
            log.append(message)
            return message.id

    async def consume(self, topic: str, group: str, *, limit: int = 10) -> list[Message]:
        if not 1 <= limit <= 1000:
            raise Invalid("limit must be between 1 and 1000")
        with self._lock:
            key = (topic, group)
            log = self._topics[topic]
            picked = log[self._next[key]:self._next[key] + limit]
            self._next[key] += len(picked)
            return list(picked)

    async def ack(self, topic: str, group: str, message_id: str) -> None:
        with self._lock:
            self._acked[(topic, group)].add(message_id)

    def acked(self, topic: str, group: str) -> set[str]:
        """The ids this group has acked. For tests."""
        with self._lock:
            return set(self._acked[(topic, group)])


class RedisStreams:
    """Redis Streams through redis.asyncio. Install the `brokers-redis` extra to use it."""

    def __init__(self, client: Any, *, maxlen: int = 100_000):
        if not 1 <= maxlen <= 10_000_000:
            raise Invalid("maxlen must be between 1 and 10000000")
        self._client = client
        self._maxlen = maxlen
        self._consumer = uuid.uuid4().hex
        self._groups: set[tuple[str, str]] = set()
        self._cursors: dict[tuple[str, str], str] = {}

    async def reclaim(self, topic: str, group: str, *, min_idle_ms: int = 60_000, limit: int = 10) -> list[Message]:
        """Take over messages that another consumer read and never acknowledged (XAUTOCLAIM).

        Only entries idle for at least `min_idle_ms` move. The scan position per (topic, group)
        moves on each call, so repeated calls reach every pending entry. Redis 6.2 replies with two
        elements and Redis 7 with three (the third lists deleted IDs, which we ignore). Only the
        first two are read here, so both versions work.
        """
        if not 1 <= limit <= 1000:
            raise Invalid("limit must be between 1 and 1000")
        if type(min_idle_ms) is not int or min_idle_ms < 1000:
            raise Invalid("min_idle_ms must be an integer of at least 1000")
        await self._ensure_group(topic, group)
        key = (topic, group)
        if key not in self._cursors and len(self._cursors) >= MAX_CURSORS:
            raise Overloaded(f"too many reclaim scans open, the limit is {MAX_CURSORS}")
        cursor = self._cursors.get(key, "0-0")
        reply = await self._client.xautoclaim(
            topic, group, self._consumer, min_idle_ms, start_id=cursor, count=limit,
        )
        self._cursors[key] = _text(reply[0])
        return [_decode(topic, entry_id, fields) for entry_id, fields in (reply[1] or []) if fields is not None]

    @classmethod
    def from_url(cls, url: str, **options: Any) -> "RedisStreams":
        try:
            import redis.asyncio as redis
        except ImportError as error:
            raise StartupError("Redis Streams needs the extra: pip install 'vector2api[brokers-redis]'") from error
        return cls(redis.from_url(url), **options)

    async def publish(self, topic: str, payload: bytes, headers: Mapping[str, str] | None = None) -> str:
        clean = _check(topic, payload, headers)
        entry = await self._client.xadd(
            topic, {"payload": payload, "headers": json.dumps(clean, sort_keys=True)},
            maxlen=self._maxlen, approximate=True,
        )
        return _text(entry)

    async def consume(self, topic: str, group: str, *, limit: int = 10) -> list[Message]:
        if not 1 <= limit <= 1000:
            raise Invalid("limit must be between 1 and 1000")
        await self._ensure_group(topic, group)
        reply = await self._client.xreadgroup(group, self._consumer, {topic: ">"}, count=limit)
        messages = []
        for _stream, entries in reply or []:
            for entry_id, fields in entries:
                headers = json.loads(_text(fields.get(b"headers", b"{}")))
                messages.append(Message(_text(entry_id), topic, bytes(fields[b"payload"]), headers))
        return messages

    async def ack(self, topic: str, group: str, message_id: str) -> None:
        await self._client.xack(topic, group, message_id)

    async def _ensure_group(self, topic: str, group: str) -> None:
        if (topic, group) in self._groups:
            return
        try:
            await self._client.xgroup_create(topic, group, id="0", mkstream=True)
        except Exception as error:
            if "BUSYGROUP" not in str(error):
                raise
        self._groups.add((topic, group))


def _text(value: Any) -> str:
    return value.decode("utf-8") if isinstance(value, bytes) else str(value)


class BrokerRelay:
    """Sends events to one topic. Satisfies `vector2.events.api.EventRelay`."""

    def __init__(self, port: BrokerPort, topic: str):
        self._port = port
        self._topic = topic

    async def send(self, event_id: str, event: object) -> None:
        value = dataclasses.asdict(event) if dataclasses.is_dataclass(event) else event
        payload = json.dumps(value, sort_keys=True, default=str).encode("utf-8")
        await self._port.publish(self._topic, payload, {"event-id": event_id})


def _decode(topic: str, entry_id: Any, fields: Mapping[Any, Any]) -> Message:
    headers = json.loads(_text(fields.get(b"headers", b"{}")))
    return Message(_text(entry_id), topic, bytes(fields[b"payload"]), headers)


def _cap(mapping: dict, limit: int, what: str) -> None:
    if len(mapping) >= limit:
        raise Overloaded(f"too many {what} waiting for acknowledgement, the limit is {limit}")


def commit_point(open_offsets: set[int], last_read: int | None) -> int | None:
    """The Kafka offset that is safe to commit: the oldest unacknowledged offset, or one past the last read.

    Acks may arrive out of order. A commit must never pass a message that is still open, or a
    crash would skip it. Returns None when nothing has been read yet.
    """
    if open_offsets:
        return min(open_offsets)
    return None if last_read is None else last_read + 1


class _KafkaGroup:
    """Per (topic, group): the consumer and the offsets read but not yet acknowledged."""

    def __init__(self, consumer: Any):
        self.consumer = consumer
        self.open: dict[int, set[int]] = {}
        self.last: dict[int, int] = {}
        self.committed: dict[int, int] = {}


class KafkaBroker:
    """Kafka through aiokafka. Message IDs are `partition:offset`.

    An ack commits the offset only up to the oldest message still open in that partition
    (`commit_point`). A crash therefore redelivers from the oldest open message, never later.
    The consumer uses `enable_auto_commit=False`, so Kafka never commits on its own.
    """

    def __init__(self, producer: Any, consumer_factory: Any, *, max_groups: int = 256):
        self._producer = producer
        self._consumer_factory = consumer_factory
        self._max_groups = max_groups
        self._groups: dict[tuple[str, str], _KafkaGroup] = {}

    @classmethod
    async def start(cls, bootstrap_servers: str, **options: Any) -> "KafkaBroker":
        try:
            from aiokafka import AIOKafkaConsumer, AIOKafkaProducer
        except ImportError as error:
            raise StartupError("Kafka needs the extra: pip install 'vector2api[brokers-kafka]'") from error
        producer = AIOKafkaProducer(bootstrap_servers=bootstrap_servers, acks="all")
        await producer.start()

        def consumer(topic: str, group: str) -> Any:
            return AIOKafkaConsumer(
                topic, bootstrap_servers=bootstrap_servers, group_id=group,
                enable_auto_commit=False, auto_offset_reset="earliest",
            )

        return cls(producer, consumer, **options)

    async def publish(self, topic: str, payload: bytes, headers: Mapping[str, str] | None = None) -> str:
        clean = _check(topic, payload, headers)
        metadata = await self._producer.send_and_wait(
            topic, value=payload, headers=[(k, v.encode("utf-8")) for k, v in clean.items()],
        )
        return f"{metadata.partition}:{metadata.offset}"

    async def consume(self, topic: str, group: str, *, limit: int = 10) -> list[Message]:
        if not 1 <= limit <= 1000:
            raise Invalid("limit must be between 1 and 1000")
        state = await self._group(topic, group)
        open_total = sum(len(offsets) for offsets in state.open.values())
        if open_total >= MAX_INFLIGHT:
            raise Overloaded(f"too many Kafka messages read but not acknowledged, the limit is {MAX_INFLIGHT}")
        batches = await state.consumer.getmany(max_records=min(limit, MAX_INFLIGHT - open_total), timeout_ms=1000)
        messages = []
        for records in batches.values():
            for record in records:
                state.open.setdefault(record.partition, set()).add(record.offset)
                state.last[record.partition] = max(record.offset, state.last.get(record.partition, -1))
                headers = {key: bytes(value).decode("utf-8") for key, value in (record.headers or [])}
                messages.append(Message(f"{record.partition}:{record.offset}", topic, bytes(record.value), headers))
        return messages

    async def ack(self, topic: str, group: str, message_id: str) -> None:
        partition, offset = _kafka_id(message_id)
        state = self._groups.get((topic, group))
        if state is None or offset not in state.open.get(partition, set()):
            raise Invalid("Kafka ack for a message this group has not read")
        state.open[partition].discard(offset)
        point = commit_point(state.open[partition], state.last.get(partition))
        if point is not None and point != state.committed.get(partition):
            from aiokafka.structs import OffsetAndMetadata, TopicPartition

            await state.consumer.commit({TopicPartition(topic, partition): OffsetAndMetadata(point, "")})
            state.committed[partition] = point

    async def close(self) -> None:
        """Stop every group consumer and the producer."""
        for state in self._groups.values():
            await state.consumer.stop()
        self._groups.clear()
        await self._producer.stop()

    async def _group(self, topic: str, group: str) -> _KafkaGroup:
        key = (topic, group)
        if key not in self._groups:
            _cap(self._groups, self._max_groups, "consumer groups")
            consumer = self._consumer_factory(topic, group)
            await consumer.start()
            self._groups[key] = _KafkaGroup(consumer)
        return self._groups[key]


def _kafka_id(message_id: str) -> tuple[int, int]:
    try:
        partition, offset = message_id.split(":", 1)
        return int(partition), int(offset)
    except ValueError:
        raise Invalid("a Kafka message ID looks like partition:offset") from None


class RabbitBroker:
    """RabbitMQ over AMQP 0-9-1 through aio-pika. A topic is a durable fanout exchange.

    Each (topic, group) gets one durable queue bound to that exchange, so every group sees
    every message. Reads use basic.get with manual acks. A delivery tag is valid only on the
    channel that delivered it, so the unacknowledged message object is kept on this channel.
    """

    def __init__(self, channel: Any, *, max_inflight: int = MAX_INFLIGHT):
        self._channel = channel
        self._max = max_inflight
        self._exchanges: dict[str, Any] = {}
        self._queues: dict[tuple[str, str], Any] = {}
        self._inflight: dict[tuple[str, str, str], Any] = {}
        self._connection: Any = None

    @classmethod
    async def open(cls, url: str, **options: Any) -> "RabbitBroker":
        try:
            import aio_pika
        except ImportError as error:
            raise StartupError("RabbitMQ needs the extra: pip install 'vector2api[brokers-rabbitmq]'") from error
        connection = await aio_pika.connect_robust(url)
        broker = cls(await connection.channel(), **options)
        broker._connection = connection
        return broker

    async def close(self) -> None:
        """Close the channel and the connection. Unacknowledged messages go back to their queues."""
        await self._channel.close()
        if self._connection is not None:
            await self._connection.close()

    async def _exchange(self, topic: str) -> Any:
        if topic not in self._exchanges:
            from aio_pika import ExchangeType

            self._exchanges[topic] = await self._channel.declare_exchange(topic, ExchangeType.FANOUT, durable=True)
        return self._exchanges[topic]

    async def _queue(self, topic: str, group: str) -> Any:
        key = (topic, group)
        if key not in self._queues:
            queue = await self._channel.declare_queue(f"{topic}.{group}", durable=True)
            await queue.bind(await self._exchange(topic))
            self._queues[key] = queue
        return self._queues[key]

    async def publish(self, topic: str, payload: bytes, headers: Mapping[str, str] | None = None) -> str:
        clean = _check(topic, payload, headers)
        import aio_pika

        message_id = uuid.uuid4().hex
        message = aio_pika.Message(body=payload, headers=clean, message_id=message_id, delivery_mode=2)
        await (await self._exchange(topic)).publish(message, routing_key="")
        return message_id

    async def consume(self, topic: str, group: str, *, limit: int = 10) -> list[Message]:
        if not 1 <= limit <= 1000:
            raise Invalid("limit must be between 1 and 1000")
        room = self._max - len(self._inflight)
        if room <= 0:
            _cap(self._inflight, self._max, "messages")  # raises: nothing may be fetched without a slot
        queue = await self._queue(topic, group)
        messages = []
        for _ in range(min(limit, room)):
            incoming = await queue.get(no_ack=False, fail=False)
            if incoming is None:
                break
            message_id = incoming.message_id or uuid.uuid4().hex
            self._inflight[(topic, group, message_id)] = incoming
            headers = {key: str(value) for key, value in (incoming.headers or {}).items()}
            messages.append(Message(message_id, topic, bytes(incoming.body), headers))
        return messages

    async def ack(self, topic: str, group: str, message_id: str) -> None:
        incoming = self._inflight.pop((topic, group, message_id), None)
        if incoming is None:
            raise Invalid("RabbitMQ ack for a message this channel did not deliver")
        await incoming.ack()


class NatsBroker:
    """NATS JetStream through nats-py. A topic is a stream with one subject, and a group is a durable pull consumer.

    Messages are read with `fetch` and acknowledged per message. Message IDs are the stream
    sequence numbers, so they are unique inside one stream.
    """

    def __init__(self, jetstream: Any, *, max_inflight: int = MAX_INFLIGHT):
        self._js = jetstream
        self._connection: Any = None
        self._max = max_inflight
        self._streams: set[str] = set()
        self._pulls: dict[tuple[str, str], Any] = {}
        self._inflight: dict[tuple[str, str, str], Any] = {}

    @classmethod
    async def open(cls, url: str, **options: Any) -> "NatsBroker":
        try:
            import nats
        except ImportError as error:
            raise StartupError("NATS needs the extra: pip install 'vector2api[brokers-nats]'") from error
        connection = await nats.connect(url)
        broker = cls(connection.jetstream(), **options)
        broker._connection = connection
        return broker

    async def close(self) -> None:
        """Drain and close the NATS connection."""
        if self._connection is not None:
            await self._connection.close()

    @staticmethod
    def _subject(topic: str) -> str:
        if not re.fullmatch(r"[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*", topic):
            raise Invalid("a NATS topic is dot-separated letters, digits, _ or -")
        return topic

    async def _stream(self, topic: str) -> str:
        name = "v2_" + hashlib.sha256(topic.encode("utf-8")).hexdigest()[:32]
        if name not in self._streams:
            await self._js.add_stream(name=name, subjects=[self._subject(topic)])
            self._streams.add(name)
        return name

    async def publish(self, topic: str, payload: bytes, headers: Mapping[str, str] | None = None) -> str:
        clean = _check(topic, payload, headers)
        self._subject(topic)
        await self._stream(topic)
        ack = await self._js.publish(topic, payload, headers=clean or None)
        return str(ack.seq)

    async def consume(self, topic: str, group: str, *, limit: int = 10) -> list[Message]:
        if not 1 <= limit <= 1000:
            raise Invalid("limit must be between 1 and 1000")
        room = self._max - len(self._inflight)
        if room <= 0:
            _cap(self._inflight, self._max, "messages")  # raises: nothing may be fetched without a slot
        pull = await self._pull(topic, group)
        try:
            fetched = await pull.fetch(batch=min(limit, room), timeout=1)
        except (asyncio.TimeoutError, TimeoutError):
            return []
        except Exception as error:
            # nats-py raises its own TimeoutError when a fetch finds nothing.
            if type(error).__name__ == "TimeoutError":
                return []
            raise
        messages = []
        for item in fetched:
            message_id = str(item.metadata.sequence.stream)
            self._inflight[(topic, group, message_id)] = item
            # nats-py exposes the headers on `headers`; `header` is kept as a fallback.
            found = getattr(item, "headers", None) or getattr(item, "header", None) or {}
            headers = {key: str(value) for key, value in found.items()}
            messages.append(Message(message_id, topic, bytes(item.data), headers))
        return messages

    async def ack(self, topic: str, group: str, message_id: str) -> None:
        item = self._inflight.pop((topic, group, message_id), None)
        if item is None:
            raise Invalid("NATS ack for a message this group did not fetch")
        await item.ack()

    async def _pull(self, topic: str, group: str) -> Any:
        key = (topic, group)
        if key not in self._pulls:
            stream = await self._stream(topic)
            self._pulls[key] = await self._js.pull_subscribe(self._subject(topic), durable=group, stream=stream)
        return self._pulls[key]
