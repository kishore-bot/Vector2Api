"""The mark that `@webhook` leaves. The module checks the values when the app
starts."""

from collections.abc import Callable, Sequence
from dataclasses import dataclass

from vector2 import Caller, Rate, StartupError
from vector2._hints import annotations_of
from vector2.declare import starts_alone

from vector2.webhooks._mail import MailGateway
from vector2.webhooks._senders import HMAC_FIELDS, Delivery, GitHub, Hmac, Sender, Standard, Stored, Stripe

_BUILT_IN = (Sender, Stripe, GitHub, Standard, Stored, Hmac, MailGateway)


@dataclass(frozen=True, slots=True)
class WebhookOptions:
    path: str
    sender: str
    scheme: str
    mail: bool
    signature_header: str
    timestamp_header: str
    prefix: str
    encoding: str
    id_field: str
    kind_field: str
    kinds: tuple[str, ...]
    # The parameter of the type `Delivery`, or "".
    delivery: str
    # `requests/unit`, as in module.toml.
    rate: str


def _declared(sender: type[Sender]) -> dict[str, str]:
    """The fields of an `Hmac`. A class of the app may set those and nothing else:
    a method would look like a check that never runs."""
    own = issubclass(sender, Hmac)
    for cls in sender.__mro__:
        if cls in _BUILT_IN or cls is object:
            continue
        for name, value in vars(cls).items():
            if name.startswith("__") and name.endswith("__"):
                continue
            if not (own and name in HMAC_FIELDS and isinstance(value, str)):
                raise StartupError(
                    f"{cls.__name__}.{name}: a sender class only declares. Every check is done by the module; "
                    f"an Hmac sets {', '.join(HMAC_FIELDS)} as texts, and the secret is in the vault"
                )
    return {name: getattr(sender, name) if own else "" for name in HMAC_FIELDS}


def webhook[F: Callable](
    path: str, *, sender: type[Sender] | None = None, kinds: Sequence[str] = (), rate: Rate = Rate(1200)
) -> Callable[[F], F]:
    """A public POST path that takes only calls signed by `sender`:

        @webhook("/stripe", sender=Stripe)
        async def paid(self, event: PaymentEvent, delivery: Delivery) -> None: ...

    The call is checked and stored, the sender gets 200, and then the method
    runs, at least once, with the tries of a job. `kinds` takes only events of
    these names and answers 200 to the others. `rate` counts for each client
    address; more get 429."""
    if not (isinstance(sender, type) and issubclass(sender, Sender)) or sender in (Sender, Hmac):
        raise StartupError(f"@webhook({path!r}) needs sender=: Stripe, GitHub, Standard, Stored or a subclass of Hmac")
    if isinstance(kinds, str):
        raise StartupError(f"@webhook({path!r}): kinds is a tuple of names, such as (\"payment.paid\",)")
    if not isinstance(rate, Rate) or type(rate.requests) is not int or not 1 <= rate.requests <= 1_000_000 \
            or rate.per not in ("second", "minute", "hour"):
        raise StartupError(f"@webhook({path!r}): rate needs a Rate with 1 to 1000000 requests per 'second', 'minute' or 'hour'")
    fields = _declared(sender)

    def leave(fn: F) -> F:
        place = fn.__qualname__
        if getattr(fn, "__vector_work__", None) is not None:
            raise StartupError(f"{place} has two marks for work. Keep one, and call a shared method from both")
        hints = annotations_of(fn)
        hints.pop("return", None)
        if any(hint is Caller or hint == "Caller" for hint in hints.values()):
            raise StartupError(f"{place}: a webhook has no caller; the sender is who calls. Remove the Caller")
        delivery = [name for name, hint in hints.items() if hint is Delivery or hint == "Delivery"]
        if len(delivery) > 1:
            raise StartupError(f"{place} takes one delivery: Delivery")
        options = WebhookOptions(
            path=path,
            sender=sender.__name__.lower(),
            scheme=sender.scheme,
            mail=issubclass(sender, MailGateway),
            kinds=tuple(kinds),
            delivery=delivery[0] if delivery else "",
            rate=f"{rate.requests}/{rate.per}",
            **fields,
        )
        fn.__vector_work__ = ("webhooks", options)
        return starts_alone("@webhook", fn)

    return leave
