# Webhooks

The module `webhooks` sends signed events to the endpoints of your tenants and
takes signed calls of other systems.

```bash
vector2 install webhooks
vector2 secrets set webhooks.data        # 32 random bytes in base64
```

It needs a database and the module `jobs`, both on the same `[db]` entry.

A new `webhooks.data`: keep the old one as `webhooks.previous_data`. A stored secret moves to the new key when it is
used: at a delivery to its endpoint, or at a good call of its sender. Keep `previous_data` until every endpoint and
sender was used; one that was not can no longer be opened without it.

## Take calls of another system

Mark a method of a unit. You write no code for headers, bytes, time or secrets.

```python
from vector2 import unit
from vector2.webhooks import Delivery, Stripe, webhook


@unit
class Billing:
    orders: Orders

    @webhook("/stripe", sender=Stripe)
    async def paid(self, event: PaymentEvent, delivery: Delivery) -> None:
        await self.orders.mark_paid(event.data.object.id)
```

The path is exactly the one that you write. Name the sender in `vector.toml` and
put its secret in the vault:

```toml
[webhooks.stripe]
kind = "webhooks"
# tenant = "acme"      # the tenant of every call of this sender
# tolerance = 300      # seconds that the signed time may differ
# max_bytes = 1048576  # a larger body gets 413
```

```bash
vector2 secrets set webhooks.stripe.secret
```

A secret is at least 16 bytes. While you change one, set the old value as
`webhooks.stripe.old_secret`: both are accepted.

The name is the class of the sender in small letters (`Stripe` gives `stripe`).
For two Stripe endpoints write `class Billing2(Stripe): pass` and set
`webhooks.billing2.secret`.

### The method

It takes the event as a dataclass, may take `delivery: Delivery`, and takes
injected values. It has no `Caller`. A value that needs a caller works only when
the sender has a `tenant`. Fields of the call that the dataclass does not name
are left out.

The tenant is the one of `vector.toml`, or none. It never comes from the body.

**The method runs at least once.** The call is checked, stored together with its
job, and answered with 200; the method runs from that job, so a slow method does
not make the sender wait. After an error or a crash it runs again, with the same
`delivery.id`. Make it safe to repeat. After 20 retries the job is dead:
see `vector2 jobs dead`.

A second call with the same id gets 200 and runs nothing. This holds for
`[webhooks] keep_days` (30): for a sender that signs no time (GitHub, or an
`Hmac` without `timestamp_header`), a copy of a call passes again after that.

`kinds=("payment.paid",)` takes only events of these names and answers 200 to
the others.

### Answers

| Status | When |
| --- | --- |
| 200 | stored now or before, or of a kind you do not take |
| 400 | signed well, but no JSON object with an event id |
| 401 | missing or wrong signature, or too old; one text for all |
| 413 | the body is over `max_bytes` |
| 429 | too many calls from this address |
| 422 | signed well, but it does not fit the type of `event` |
| 503 | it could not be stored; the sender tries again |

`format` and `pattern` rules of a text field are checked only when the method
runs. A call that breaks one gets 200 and its job is dead.

Each client address may send 1200 calls a minute; more get 429. Change it with
`rate=Rate(100, per="second")`. Behind a proxy that hides the address, all
senders count as one.

### Senders

| Class | Signature | Signed |
| --- | --- | --- |
| `Stripe` | `stripe-signature` | time and body |
| `GitHub` | `x-hub-signature-256` | body only |
| `Standard` | Standard Webhooks, `webhook-*` | id, time and body |
| `Stored` | Standard Webhooks, a secret of each tenant | id, time and body |
| your `Hmac` | your headers | time and body, or body |

GitHub signs neither the delivery id nor the event name. So the body is also
remembered: the same body is handled once. Do not decide anything important by
`delivery.kind` of a GitHub call.

Each path has a sender of its own (`Stored` may have several paths). For a second
endpoint at Stripe write `class Second(Stripe): pass` and give it its own secret.

For another sender declare it. A method in the class is refused.

```python
class Acme(Hmac):
    signature_header = "x-acme-signature"
    timestamp_header = "x-acme-time"   # "" when the sender signs no time
    prefix = "sha256="
    encoding = "hex"                   # or "base64"
    id_field = "id"                    # fields of the body
    kind_field = "type"
```

The headers `authorization` and `cookie` cannot carry a signature.

### A sender of each tenant

```python
@webhook("/shop", sender=Stored)
async def shop(self, event: ShopEvent, delivery: Delivery) -> None: ...
```

```python
added = await hooks.add_sender("main shop", tenant="acme")
# Give the other system added.secret and the address /shop?sender=<added.id>
```

The tenant of the call is the one of that sender. `secret=` takes a secret that
the other system made (`whsec_...`). `[webhooks.stored]` with `kind = "webhooks"`
takes `tolerance` and `max_bytes`, and no secret or tenant.

## Say what you send

Declare the event as a dataclass and the API description shows it under `webhooks` ([openapi.md](openapi.md)), with the
body and the headers that an endpoint gets. `@sends` goes on a `@command`; a `@query` cannot send. On a `@job` or a
`@listen` method it is not read, so name the event on the command that leads to it.

```python
from dataclasses import dataclass

from vector2 import command, unit
from vector2.webhooks import Webhooks, outgoing, sends


@outgoing("order.paid")
@dataclass
class OrderPaid:
    order: int


@unit
class Orders:
    hooks: Webhooks

    @command(allow="orders:write")
    @sends(OrderPaid)
    async def pay(self, id: int) -> None:
        await self.hooks.send(OrderPaid(id))
```

`hooks.send("order.paid", {"order": id})` sends the same.
