"""Signed webhooks out and in (Standard Webhooks). Declarations only: the work is
done in Rust, by the module `webhooks`.

    await self.hooks.send("order.paid", {"order": order_id})

In a `@command` the event is stored in its transaction: with the data, or not at
all. Delivery is at least once, with the same `webhook-id` over all tries.

To take calls of another system, mark a method of a unit:

    @webhook("/stripe", sender=Stripe)
    async def paid(self, event: PaymentEvent, delivery: Delivery) -> None: ...

The module checks the signature, stores the call and answers 200; then the method
runs as a job. The secret comes from the vault
(`vector2 secrets set webhooks.stripe.secret`). See docs/webhooks.md.

The settings are `[webhooks]` of vector.toml; the key that seals stored secrets
comes from the vault (`vector2 secrets set webhooks.data`, 32 bytes in base64).
"""

import dataclasses
import json
from collections.abc import Sequence
from dataclasses import dataclass, field
from datetime import date, time, timedelta
from decimal import Decimal
from uuid import UUID

from vector2 import _loop
from vector2._engine import delta_text, module_ask, set_items
from vector2.db import context
from vector2.webhooks._mail import InboundMail, MailAttachment, MailGateway
from vector2.webhooks._mark import webhook
from vector2.webhooks._outgoing import event_name, outgoing, sends
from vector2.webhooks._senders import Delivery, GitHub, Hmac, Sender, Standard, Stored, Stripe

__all__ = [
    "AddedEndpoint", "DeadDelivery", "Delivery", "Endpoint", "GitHub", "Hmac", "Sender", "Standard", "Stored",
    "InboundMail", "MailAttachment", "MailGateway", "StoredSender", "Stripe", "Webhooks", "outgoing", "sends",
    "webhook",
]


@dataclass(frozen=True, slots=True)
class AddedEndpoint:
    """`secret` is shown only here: give it to the owner of the endpoint."""

    id: str
    secret: str = field(repr=False)


@dataclass(frozen=True, slots=True)
class Endpoint:
    """`state` is "active", "paused" (after many failures, until `paused_until`,
    a Unix time) or "off"."""

    id: str
    url: str
    events: list[str]
    state: str
    failures: int
    paused_until: int | None
    last_error: str


@dataclass(frozen=True, slots=True)
class DeadDelivery:
    id: str
    endpoint: str
    event: str
    tries: int
    status: int
    error: str
    made: int


@dataclass(frozen=True, slots=True)
class StoredSender:
    """A sender of `sender=Stored`, with a secret of its own."""

    id: str
    name: str


def _plain(value):
    if isinstance(value, (UUID, Decimal)):
        return str(value)
    if isinstance(value, date | time):
        return value.isoformat()
    if isinstance(value, timedelta):
        return delta_text(value)
    if isinstance(value, set | frozenset):
        return set_items(value)
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return {field.name: getattr(value, field.name) for field in dataclasses.fields(value)}
    raise TypeError(f"an event cannot hold a {type(value).__name__}; pass plain values or a dataclass")


# `send` without `data`: None is a value that an event may carry.
_ABSENT = object()


class Webhooks:
    """Ask for it by type. Every method works on the tenant of the request;
    where there is no request (a job, a command), pass `tenant=`."""

    async def _ask(self, service: str, tenant: str | None, *values):
        return await module_ask(f"webhooks.{service}/1", (_loop.asker.get(), tenant, *values), None, "")

    async def send(self, event: object, data: object = _ABSENT, *, tenant: str | None = None) -> str:
        """Stores the event for every endpoint of the tenant that listens, and
        gives the event id. `event` is its name, with `data` as a dict, a list
        or a dataclass; or `event` is one object of an `@outgoing` class."""
        if not isinstance(event, str):
            name = event_name(event)
            if name is None or isinstance(event, type) or data is not _ABSENT:
                raise TypeError("webhooks.send takes a name and data, or one object of a class marked @outgoing")
            event, data = name, event
        elif data is _ABSENT:
            raise TypeError("webhooks.send with a name needs the data: send(\"order.paid\", {...})")
        scope = context.current.get()
        if scope is not None and scope.writes is False:
            raise RuntimeError("webhooks.send is not allowed in a @query, which only reads. Use a @command.")
        payload = json.dumps(data, default=_plain, allow_nan=False, separators=(",", ":")).encode()
        entry = await module_ask("webhooks.open/1", (), None, "")
        transaction = await context.transaction(entry)
        try:
            return await self._ask("send", tenant, transaction, event, payload)
        except BaseException:
            # A part of the event may be written: the command must not commit it.
            if transaction is not None:
                context.current.get().failed = True
            raise

    # Tells the engine that this class calls a module: a handler that uses it runs
    # in the scope of the modules, so `send` joins the transaction of a `@command`.
    send.__vector_direct__ = None

    async def add(self, url: str, events: Sequence[str] = (), *, tenant: str | None = None) -> AddedEndpoint:
        """A new endpoint: an HTTPS address with a public host name. No `events`
        means all of them."""
        return AddedEndpoint(*await self._ask("add", tenant, url, list(events)))

    async def endpoints(self, *, tenant: str | None = None) -> list[Endpoint]:
        return [Endpoint(*row) for row in await self._ask("list", tenant)]

    async def change(
        self, id: str, *, url: str | None = None, events: Sequence[str] | None = None,
        active: bool | None = None, tenant: str | None = None,
    ) -> bool:
        """Changes what is given, and ends a pause."""
        names = None if events is None else list(events)
        return await self._ask("change", tenant, id, url, names, active)

    async def remove(self, id: str, *, tenant: str | None = None) -> bool:
        return await self._ask("remove", tenant, id)

    async def test(self, id: str, *, tenant: str | None = None) -> str:
        """Sends the event "webhooks.test" to one endpoint, as any event."""
        return await self._ask("test", tenant, id)

    async def new_secret(self, id: str, *, overlap: int = 86400, tenant: str | None = None) -> str:
        """The old secret signs too for `overlap` seconds, up to a week."""
        return await self._ask("rotate", tenant, id, overlap)

    async def dead(self, *, limit: int = 50, tenant: str | None = None) -> list[DeadDelivery]:
        """Deliveries that ended without success, newest first."""
        return [DeadDelivery(*row) for row in await self._ask("dead", tenant, limit)]

    async def retry(self, delivery_id: str, *, tenant: str | None = None) -> bool:
        return await self._ask("retry", tenant, delivery_id)

    async def add_sender(self, name: str, *, secret: str | None = None, tenant: str | None = None) -> AddedEndpoint:
        """A sender of `@webhook(..., sender=Stored)`: it calls that path with
        `?sender=<id>`. Give `secret` (whsec_...) when the other system made it."""
        return AddedEndpoint(*await self._ask("add_sender", tenant, name, secret))

    async def senders(self, *, tenant: str | None = None) -> list[StoredSender]:
        return [StoredSender(*row) for row in await self._ask("senders", tenant)]

    async def remove_sender(self, id: str, *, tenant: str | None = None) -> bool:
        return await self._ask("remove_sender", tenant, id)

    async def new_sender_secret(
        self, id: str, *, secret: str | None = None, overlap: int = 86400, tenant: str | None = None
    ) -> str:
        return await self._ask("rotate_sender", tenant, id, secret, overlap)
