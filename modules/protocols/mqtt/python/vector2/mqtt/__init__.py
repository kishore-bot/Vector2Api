"""MQTT 5. Declarations only: the work is done in Rust, by the module `mqtt`.

    @on_message("meters/+/reading", sender=Meters)
    async def reading(self, reading: Reading, delivery: Delivery) -> None: ...

The module checks the message, stores it with its job and only then acknowledges
it; the method runs as that job, at least once. Who may send and which tenant it
is stands in the sender class and the settings, never in the method. Stored
events go out with `[events] forward = ["mqtt/out"]`. See docs/mqtt.md."""

from vector2.mqtt._mark import on_message
from vector2.mqtt._senders import Delivery, Sender, Signed

__all__ = ["Delivery", "Sender", "Signed", "on_message"]
