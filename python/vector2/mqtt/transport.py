"""The wire seam between the bridge and an MQTT client library.

The bridge needs four things from a client: subscribe, publish with QoS 1 that
returns only after PUBACK, receive messages one at a time, and acknowledge a
received message explicitly. That last one is what makes the inbox durable: the
broker must not get PUBACK until the row is committed.

`AiomqttTransport` is not implemented here. Before it is, the chosen library
must be checked for manual acknowledgement of QoS 1 packets, because a client
that acknowledges on receipt breaks the durability claim. Until then the class
refuses to connect.
"""

from collections.abc import AsyncIterator
from dataclasses import dataclass
from typing import Protocol

from vector2.core.errors import StartupError


@dataclass(frozen=True, slots=True)
class Inbound:
    topic: str
    payload: bytes
    key: str  # stable across redelivery: the packet identifier with the session, or a digest


class Transport(Protocol):
    async def connect(self) -> None: ...
    async def subscribe(self, topic_filter: str, qos: int) -> None: ...
    async def publish(self, topic: str, payload: bytes, qos: int) -> None:
        """Return after the broker acknowledges a QoS 1 publish (PUBACK)."""
        ...
    def messages(self) -> AsyncIterator[Inbound]: ...
    async def ack(self, message: Inbound) -> None: ...
    async def close(self) -> None: ...


class AiomqttTransport:
    """Placeholder for the real client. It refuses to start until its acknowledgements are verified."""

    async def connect(self) -> None:
        raise StartupError(
            "The aiomqtt transport is not verified yet. Check manual QoS 1 acknowledgement "
            "in the chosen library before it is used"
        )

    async def subscribe(self, topic_filter: str, qos: int) -> None:
        raise StartupError("transport not connected")

    async def publish(self, topic: str, payload: bytes, qos: int) -> None:
        raise StartupError("transport not connected")

    def messages(self) -> AsyncIterator[Inbound]:
        raise StartupError("transport not connected")

    async def ack(self, message: Inbound) -> None:
        raise StartupError("transport not connected")

    async def close(self) -> None:
        return None
