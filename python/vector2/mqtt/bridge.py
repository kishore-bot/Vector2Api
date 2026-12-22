"""MQTT 5 bridge: QoS 1 in and out, per-tenant prefixes, durable inbox and outbox.

Spec versions: MQTT Version 5.0 (OASIS, 7 March 2019), QoS 1 at-least-once delivery
with PUBACK (sections 4.3.2 and 3.4). Delivery to app handlers is at least once,
and the inbox dedupe key makes a completed message a no-op on redelivery.

Inbound: a message is stored in the inbox, then handled, then acknowledged.
The broker gets PUBACK only after the handler finishes. If the worker dies
before that, the broker redelivers (the session keeps it), and `replay()` runs
any rows that were stored but not finished.

Outbound: `publish` stores the message in the outbox. `drain` sends each row with
QoS 1 and deletes it only after PUBACK, so a restart resends what was not confirmed.

Handlers receive `(tenant, rest, payload)`. The app wires them to `@event` types
with `publish` inside a unit. Events in `vector2.events` are not wired here yet.
"""

import logging
import uuid
from collections.abc import Awaitable, Callable, Iterable
from dataclasses import dataclass

from vector2.core.errors import Invalid
from vector2.mqtt import topics
from vector2.mqtt.settings import MqttSettings, check_transport
from vector2.mqtt.store import MAX_ATTEMPTS, MAX_BATCH, MAX_PAYLOAD, Store
from vector2.mqtt.transport import Inbound, Transport

_LOG = logging.getLogger("vector2.mqtt")
QOS_AT_LEAST_ONCE = 1

Handler = Callable[[str, str, bytes], Awaitable[None]]


@dataclass(frozen=True, slots=True)
class MqttMessage:
    """What an event relay sends: the tenant, the topic within the tenant, and the bytes."""

    tenant: str
    rest: str
    payload: bytes


class MqttBridge:
    def __init__(self, store: Store, transport: Transport, settings: MqttSettings, *,
                 tenants: Iterable[str], routes: Iterable[tuple[str, Handler]] = (),
                 release: bool = False):
        check_transport(settings, release=release)
        self._store = store
        self._transport = transport
        self._tenants = frozenset(topics.check_tenant(t) for t in tenants)
        if not self._tenants:
            raise Invalid("The bridge needs at least one tenant")
        self._routes = tuple(routes)
        for topic_filter, _ in self._routes:
            if not isinstance(topic_filter, str) or not topic_filter or "\x00" in topic_filter:
                raise Invalid("A route needs a topic filter as text")

    async def start(self) -> None:
        """Connect, subscribe each tenant's prefix at QoS 1, and finish stored inbound rows."""
        await self._transport.connect()
        for tenant in sorted(self._tenants):
            await self._transport.subscribe(topics.subscription(tenant), QOS_AT_LEAST_ONCE)
        await self.replay()

    async def stop(self) -> None:
        await self._transport.close()

    async def publish(self, tenant: str, rest: str, payload: bytes, *, key: str | None = None) -> str:
        """Store a message for sending. Returns the key that identifies it in the outbox."""
        self._require_tenant(tenant)
        topic = topics.full_topic(tenant, rest)
        _check_payload(payload)
        message_key = key or uuid.uuid4().hex
        await self._store.add_outbox(tenant, message_key, topic, payload)
        return message_key

    async def drain(self) -> int:
        """Send up to one batch of stored messages. Returns how many were confirmed."""
        sent = 0
        for row in await self._store.outbox_pending(MAX_BATCH):
            try:
                await self._transport.publish(row.topic, row.payload, QOS_AT_LEAST_ONCE)
            except Exception:
                attempts = await self._store.outbox_failed(row.tenant, row.key)
                _LOG.warning("mqtt publish failed tenant=%s attempts=%d", row.tenant, attempts)
                if attempts >= MAX_ATTEMPTS:
                    _LOG.error("mqtt publish gave up tenant=%s; the row stays for inspection", row.tenant)
                break
            await self._store.outbox_done(row.tenant, row.key)
            sent += 1
        return sent

    async def run(self) -> None:
        """Handle inbound messages until the transport stops."""
        async for message in self._transport.messages():
            await self._receive(message)

    async def replay(self) -> int:
        """Finish inbound rows stored before a restart. Returns how many were handled."""
        handled = 0
        # Bounded: a failing row gains an attempt on each pass and turns dead at MAX_ATTEMPTS.
        for _ in range(MAX_ATTEMPTS):
            rows = await self._store.inbound_pending(MAX_BATCH)
            if not rows:
                break
            for row in rows:
                await self._handle(row.tenant, row.key, row.topic, row.payload, message=None)
                handled += 1
        return handled

    async def _receive(self, message: Inbound) -> None:
        parsed = topics.tenant_of(message.topic)
        if parsed is None or parsed[0] not in self._tenants or len(message.payload) > MAX_PAYLOAD:
            # Outside this app or too large: acknowledge so the broker does not resend forever.
            _LOG.warning("mqtt message dropped: outside the app prefix or too large")
            await self._transport.ack(message)
            return
        tenant, _ = parsed
        await self._store.save_inbound(tenant, message.key, message.topic, message.payload)
        state = await self._store.inbound_state(tenant, message.key)
        if state in ("done", "dead"):
            await self._transport.ack(message)
            return
        await self._handle(tenant, message.key, message.topic, message.payload, message=message)

    async def _handle(self, tenant: str, key: str, topic: str, payload: bytes,
                      message: Inbound | None) -> None:
        rest = topic[len(topics.prefix(tenant)):]
        try:
            for topic_filter, handler in self._routes:
                if topics.matches(topic_filter, rest):
                    await handler(tenant, rest, payload)
        except Exception:
            attempts = await self._store.inbound_failed(tenant, key)
            _LOG.warning("mqtt handler failed tenant=%s attempts=%d", tenant, attempts)
            if attempts >= MAX_ATTEMPTS:
                await self._store.inbound_dead(tenant, key)
                if message is not None:
                    await self._transport.ack(message)
            return  # not acknowledged: the broker redelivers the message
        await self._store.inbound_done(tenant, key)
        if message is not None:
            await self._transport.ack(message)

    def _require_tenant(self, tenant: str) -> None:
        if tenant not in self._tenants:
            raise Invalid("This bridge does not serve that tenant")


class MqttRelay:
    """Adapter for `vector2.events` relays: `send(event_id, event)` stores the event for sending.

    The event must be an `MqttMessage`. The event ID is the outbox key, so a
    repeated send of the same event is stored once.
    """

    def __init__(self, bridge: MqttBridge):
        self._bridge = bridge

    async def send(self, event_id: str, event: object) -> None:
        if not isinstance(event, MqttMessage):
            raise Invalid("MqttRelay sends MqttMessage values")
        await self._bridge.publish(event.tenant, event.rest, event.payload, key=event_id)


def _check_payload(payload: object) -> None:
    if not isinstance(payload, bytes) or len(payload) > MAX_PAYLOAD:
        raise Invalid(f"payload must be bytes of at most {MAX_PAYLOAD} bytes")
