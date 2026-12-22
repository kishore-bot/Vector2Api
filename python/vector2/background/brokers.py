"""Message broker bridges behind one small port.

`BrokerPort` is what an app uses. `MemoryBroker` is the in-process fake for tests
and local runs. `RedisStreams` is a real adapter and imports `redis` only when it
is used, so it needs the optional extra `brokers-redis`. `BrokerRelay` satisfies
the existing `vector2.events.api.EventRelay` protocol, so events can go to any
broker that has this port.

Kafka, RabbitMQ and NATS adapters are not written yet (see the phase record).
"""

import dataclasses
import json
import threading
import uuid
from collections import defaultdict
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any, Protocol

from vector2.core.errors import Invalid, Overloaded, StartupError

MAX_PAYLOAD = 1024 * 1024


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

    @classmethod
    def from_url(cls, url: str, **options: Any) -> "RedisStreams":
        try:
            import redis.asyncio as redis
        except ImportError as error:
            raise StartupError("Redis Streams needs the extra: pip install 'vector2[brokers-redis]'") from error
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
