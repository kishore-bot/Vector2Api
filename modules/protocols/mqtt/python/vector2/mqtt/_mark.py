"""The mark that `@on_message` leaves. The module checks the values when the app
starts."""

from collections.abc import Callable
from dataclasses import dataclass

from vector2 import Caller, StartupError
from vector2._hints import annotations_of
from vector2.declare import starts_alone

from vector2.mqtt._senders import Delivery, Sender, Signed


@dataclass(frozen=True, slots=True)
class MessageOptions:
    topic: str
    # The class name in small letters; "" for `public=True`.
    sender: str
    # The parameter of the type `Delivery`, or "".
    delivery: str


def _name(topic: str, sender: type[Sender] | None, public: bool) -> str:
    if public:
        if sender is not None:
            raise StartupError(f"@on_message({topic!r}) has sender= and public=True. Keep one")
        return ""
    if not (isinstance(sender, type) and issubclass(sender, Signed)) or sender is Signed:
        raise StartupError(
            f"@on_message({topic!r}) needs sender= a subclass of Signed, or public=True for unsigned messages"
        )
    own = [name for name in vars(sender) if not (name.startswith("__") and name.endswith("__"))]
    if own or sender.__bases__ != (Signed,):
        raise StartupError(
            f"{sender.__name__}: a sender class only declares. Derive it from Signed and leave it empty; "
            f"its tenant is in [mqtt.{sender.__name__.lower()}] and its secret in the vault"
        )
    return sender.__name__.lower()


def on_message[F: Callable](
    topic: str,
    *,
    sender: type[Sender] | None = None,
    public: bool = False,
    allow: object = None,
    rate: object = None,
) -> Callable[[F], F]:
    """Takes the messages of a topic filter (`orders/+/paid`, `meters/#`):

        @on_message("orders/+/paid", sender=Shop)
        async def paid(self, paid: Paid, delivery: Delivery) -> None: ...

    `sender` checks a signature over topic and payload. `public=True` takes what
    anyone who may publish on the broker sends; its tenant is that of `tenants`."""
    if not isinstance(topic, str):
        raise StartupError("@on_message needs a topic filter as text, such as \"orders/+/paid\"")
    if allow is not None:
        raise StartupError(f"@on_message({topic!r}): a message has no caller, so allow= cannot hold. Remove it")
    if rate is not None:
        raise StartupError(f"@on_message({topic!r}): rate= is not there yet. Remove it and limit at the broker")
    name = _name(topic, sender, public)

    def leave(fn: F) -> F:
        place = fn.__qualname__
        if getattr(fn, "__vector_work__", None) is not None:
            raise StartupError(f"{place} has two marks for work. Keep one, and call a shared method from both")
        hints = annotations_of(fn)
        hints.pop("return", None)
        if any(hint is Caller or hint == "Caller" for hint in hints.values()):
            raise StartupError(f"{place}: a message has no caller; the sender is who sends. Remove the Caller")
        delivery = [key for key, hint in hints.items() if hint is Delivery or hint == "Delivery"]
        if len(delivery) > 1:
            raise StartupError(f"{place} takes one delivery: Delivery")
        options = MessageOptions(topic=topic, sender=name, delivery=delivery[0] if delivery else "")
        fn.__vector_work__ = ("mqtt", options)
        return starts_alone("@on_message", fn)

    return leave
