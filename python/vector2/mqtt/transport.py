"""The wire seam between the bridge and an MQTT 5 client library.

The bridge needs four things from a client: subscribe, publish with QoS 1 that
returns only after PUBACK, receive messages one at a time, and acknowledge a
received message explicitly. That last one is what makes the inbox durable: the
broker must not get PUBACK until the row is committed.

`PahoTransport` uses paho-mqtt 2.x with `manual_ack=True`. paho then sends PUBACK
only when `ack(mid, qos)` is called, not when `on_message` returns (checked in
paho-mqtt 2.2.0 docs, PyPI page dated 2026-11-04). The optional extra is
`mqtt = ["paho-mqtt>=2.2,<3"]`; paho is imported only when a transport is built.

The inbound key is the MQTT 5 user property `vector2-key` when the sender set one, otherwise
a fresh random ID. The sender's key makes redelivery a no-op; without it the bridge gives
at-least-once delivery. Packet IDs are reused after PUBACK, so they are never used as the key.
They are kept only for `ack`.
"""

import asyncio
import logging
import uuid
from collections.abc import AsyncIterator, Callable
from dataclasses import dataclass
from types import SimpleNamespace
from typing import Any, Protocol

from vector2.core.errors import StartupError, Unavailable
from vector2.mqtt.settings import MqttSettings, check_transport

_LOG = logging.getLogger("vector2.mqtt")
KEY_PROPERTY = "vector2-key"
# Also the MQTT 5 Receive Maximum: the broker never has more unacknowledged messages than this.
QUEUE_SIZE = 256
PUBLISH_TIMEOUT = 30.0
CONNECT_TIMEOUT = 30.0
MAX_RECONNECTS = 10
BACKOFF_CAP = 60.0
_END = object()


@dataclass(frozen=True, slots=True)
class Inbound:
    topic: str
    payload: bytes
    key: str  # the sender's key property (stable across redelivery), else a random ID
    packet_id: int = 0  # only for `ack`; reused by the broker after PUBACK, so never a key


class Transport(Protocol):
    async def connect(self) -> None: ...
    async def subscribe(self, topic_filter: str, qos: int) -> None: ...
    async def publish(self, topic: str, payload: bytes, qos: int, *, key: str | None = None) -> None:
        """Return after the broker acknowledges a QoS 1 publish (PUBACK)."""
        ...
    def messages(self) -> AsyncIterator[Inbound]: ...
    async def ack(self, message: Inbound) -> None: ...
    async def close(self) -> None: ...


def _key(properties: Any, topic: str, payload: bytes) -> str:
    """The sender's key when it set one. Otherwise a fresh ID, so a repeated payload is never dropped.

    Dedupe across redeliveries needs the sender to set the `vector2-key` property. Without it, the
    bridge gives at-least-once delivery: a broker redelivery may be handled twice.
    """
    for name, value in getattr(properties, "UserProperty", None) or []:
        if name == KEY_PROPERTY and type(value) is str and 1 <= len(value) <= 128:
            return value
    return uuid.uuid4().hex


def _paho_client(settings: MqttSettings) -> Any:
    """Build a paho client with manual acknowledgement. Imported here so the extra is optional."""
    try:
        from paho.mqtt import client as mqtt
        from paho.mqtt.enums import CallbackAPIVersion, MQTTProtocolVersion
    except ImportError as error:
        raise StartupError("MQTT needs the extra: pip install 'vector2api[mqtt]'") from error
    return mqtt.Client(
        CallbackAPIVersion.VERSION2, client_id=settings.client_id,
        protocol=MQTTProtocolVersion.MQTTv5, manual_ack=True,
    )


def _properties(kind: str) -> Any:
    """MQTT 5 properties for CONNECT or PUBLISH. Without paho (only with a fake client) a plain object."""
    try:
        from paho.mqtt.packettypes import PacketTypes
        from paho.mqtt.properties import Properties
    except ImportError:
        return SimpleNamespace()
    return Properties(getattr(PacketTypes, kind))


class PahoTransport:
    """paho-mqtt 2.x over MQTT 5 with manual QoS 1 acknowledgement.

    `client_factory(settings)` returns the client object. Tests pass a fake, so this
    class runs without paho installed. paho's network thread calls the `on_*`
    methods; each one hands its work to the asyncio loop with `call_soon_threadsafe`.
    """

    def __init__(self, settings: MqttSettings, *, client_factory: Callable[[MqttSettings], Any] = _paho_client):
        self._settings = settings
        self._factory = client_factory
        self._client: Any = None
        self._loop: asyncio.AbstractEventLoop | None = None
        self._queue: asyncio.Queue | None = None
        self._connected: asyncio.Future | None = None
        self._pending: dict[int, asyncio.Future] = {}
        self._subscriptions: list[tuple[str, int]] = []
        self._failures = 0
        self._closing = False
        self._fatal: Exception | None = None

    async def connect(self) -> None:
        if self._client is not None:
            return
        # Refuse plaintext with a password here too: a transport can be used without the bridge.
        check_transport(self._settings, release=False)
        self._loop = asyncio.get_running_loop()
        self._queue = asyncio.Queue(maxsize=QUEUE_SIZE)
        self._connected = self._loop.create_future()
        client = self._factory(self._settings)
        client.on_connect = self._on_connect
        client.on_message = self._on_message
        client.on_publish = self._on_publish
        client.on_disconnect = self._on_disconnect
        s = self._settings
        if s.tls:
            client.tls_set(ca_certs=s.ca_file)
        if s.username is not None:
            # The password is revealed here only, and only after the TLS check in settings.
            client.username_pw_set(s.username, s.password.reveal() if s.password is not None else None)
        client.reconnect_delay_set(min_delay=1, max_delay=int(BACKOFF_CAP))
        props = _properties("CONNECT")
        props.SessionExpiryInterval = s.session_expiry_seconds
        props.ReceiveMaximum = QUEUE_SIZE
        # connect_async only queues the socket work; the loop thread performs the TCP and TLS handshake.
        client.connect_async(s.host, s.port, s.keepalive, clean_start=False, properties=props)
        client.loop_start()
        self._client = client
        try:
            await asyncio.wait_for(self._connected, CONNECT_TIMEOUT)
        except (TimeoutError, Unavailable):
            await self.close()
            raise Unavailable("MQTT broker refused or did not answer the connection. Check the credentials") from None

    async def subscribe(self, topic_filter: str, qos: int) -> None:
        client = self._require()
        if qos != 1:
            raise StartupError("The bridge subscribes at QoS 1 only")
        self._subscriptions.append((topic_filter, qos))
        rc, _ = client.subscribe(topic_filter, qos)
        if rc != 0:
            raise Unavailable("MQTT subscribe failed. Check the topic filter and broker permissions")

    async def publish(self, topic: str, payload: bytes, qos: int, *, key: str | None = None) -> None:
        client = self._require()
        if qos != 1:
            raise StartupError("The bridge publishes at QoS 1 only")
        props = None
        if key is not None:
            props = _properties("PUBLISH")
            props.UserProperty = [(KEY_PROPERTY, key)]
        info = client.publish(topic, payload, qos=1, properties=props)
        if info.rc != 0:
            raise Unavailable("MQTT refused the publish before sending it")
        future = self._loop.create_future()
        self._pending[info.mid] = future
        try:
            await asyncio.wait_for(future, PUBLISH_TIMEOUT)
        finally:
            self._pending.pop(info.mid, None)

    def messages(self) -> AsyncIterator[Inbound]:
        return self._messages()

    async def _messages(self) -> AsyncIterator[Inbound]:
        queue = self._require_queue()
        while True:
            item = await queue.get()
            if item is _END:
                if self._fatal is not None:
                    raise self._fatal
                return
            yield item

    async def ack(self, message: Inbound) -> None:
        client = self._require()
        if message.packet_id:
            client.ack(message.packet_id, 1)

    async def close(self) -> None:
        self._closing = True
        client, self._client = self._client, None
        if self._queue is not None:
            try:
                self._queue.put_nowait(_END)
            except asyncio.QueueFull:
                pass
        for future in self._pending.values():
            if not future.done():
                future.set_exception(Unavailable("MQTT transport closed before the broker acknowledged"))
        if client is not None:
            client.disconnect()
            client.loop_stop()

    # paho callbacks: these run on paho's network thread.

    def _on_connect(self, client, userdata, flags, reason_code, properties) -> None:
        self._loop.call_soon_threadsafe(self._settle_connect, reason_code)
        if not reason_code.is_failure:
            self._failures = 0
            for topic_filter, qos in list(self._subscriptions):
                client.subscribe(topic_filter, qos)

    def _settle_connect(self, reason_code) -> None:
        if self._connected is not None and not self._connected.done():
            if reason_code.is_failure:
                self._connected.set_exception(Unavailable("MQTT broker refused the connection"))
            else:
                self._connected.set_result(None)

    def _on_message(self, client, userdata, message) -> None:
        inbound = Inbound(
            message.topic, bytes(message.payload),
            _key(message.properties, message.topic, bytes(message.payload)), message.mid,
        )
        self._loop.call_soon_threadsafe(self._enqueue, inbound)

    def _enqueue(self, inbound: Inbound) -> None:
        try:
            self._queue.put_nowait(inbound)
        except asyncio.QueueFull:
            # Receive Maximum keeps this from happening. If it does, the message stays unacknowledged.
            _LOG.error("mqtt inbox queue is full; the message stays unacknowledged for redelivery")

    def _on_publish(self, client, userdata, mid, reason_code, properties) -> None:
        self._loop.call_soon_threadsafe(self._settle_publish, mid, reason_code)

    def _settle_publish(self, mid: int, reason_code) -> None:
        future = self._pending.get(mid)
        if future is None or future.done():
            return
        if reason_code.is_failure:
            future.set_exception(Unavailable("MQTT broker rejected the publish. Check topic permissions"))
        else:
            future.set_result(None)

    def _on_disconnect(self, client, userdata, flags, reason_code, properties) -> None:
        if self._closing:
            return
        self._failures += 1
        _LOG.warning("mqtt disconnected; reconnect attempt %d of %d", self._failures, MAX_RECONNECTS)
        if self._failures > MAX_RECONNECTS:
            self._loop.call_soon_threadsafe(self._give_up)

    def _give_up(self) -> None:
        self._fatal = Unavailable("MQTT reconnect gave up after the maximum attempts. Check the broker")
        try:
            self._queue.put_nowait(_END)
        except asyncio.QueueFull:
            pass

    def _require(self) -> Any:
        if self._client is None:
            raise Unavailable("MQTT transport is not connected. Call connect() first")
        return self._client

    def _require_queue(self) -> asyncio.Queue:
        if self._queue is None:
            raise Unavailable("MQTT transport is not connected. Call connect() first")
        return self._queue
