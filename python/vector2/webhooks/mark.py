"""`@webhook`: marks the method that handles the calls of one sender."""

from collections.abc import Callable

from vector2.core.errors import StartupError
from vector2.core.route_limits import Rate
from vector2.core.unit import _mark
from vector2.webhooks.senders import Sender


# Generous: a sender posts from a few addresses, and some do not send a refused call again.
DEFAULT_RATE = Rate(100, per="second")


def webhook[F: Callable](*, sender: type[Sender], path: str | None = None,
                         rate: Rate | None = None) -> Callable[[F], F]:
    """A public POST route that takes only calls signed by `sender`:

        @webhook(path="/github", sender=GitHub)
        async def pushed(self, event: Push, delivery: Delivery) -> None: ...

    Without `rate`, and without `Access(rate=...)`, one address may call it
    `DEFAULT_RATE` often.

    The method gets the body as a dataclass, without the fields that it does not
    name, and runs in one transaction together with the note that this event was
    handled. When it raises, both are rolled back and the sender tries again."""
    if not (isinstance(sender, type) and issubclass(sender, Sender)):
        raise StartupError("@webhook(sender=...) takes Stripe, GitHub or your own subclass of Hmac or Sender")
    return _mark(None, "POST", path, True, rate=rate, extra={"raw": True, "mcp": False, "webhook": sender})
