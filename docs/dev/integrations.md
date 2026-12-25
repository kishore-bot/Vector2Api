# CSV, incoming webhooks, personal data, SMS and push

Four parts that many apps need. An app that does not use one pays nothing for it.

## CSV

```python
from dataclasses import dataclass

from vector2 import Model, Repo, Reply, Request, Db, key, query, raw, unit
from vector2.csvfile import csv_reply, read_csv


class Order(Model, tenant=True):
    id: int = key()
    tenant_id: str
    product: str
    amount: int


@dataclass
class OrderLine:
    product: str
    amount: int


@unit
class Orders:
    db: Db
    orders: Repo[Order]

    @query(path="/export", allow="orders:read")
    async def export(self) -> Reply:
        return csv_reply(self.orders.find(), OrderLine, name="orders.csv")

    @raw("POST", "/import", allow="orders:write")
    async def upload(self, request: Request) -> Reply:
        sheet = read_csv(request.body, OrderLine)
        if sheet.errors:
            return Reply.json(sheet.errors, status=422)     # line, field, message
        await self.db.add_all([Order.of(row) for row in sheet.rows])
        return Reply(204)
```

Export:

- The source is a query of a repository (no `order`, no `limit`: it is read by key, 1,000 rows at a time) or an
  iterator of rows. Memory stays flat.
- The method is an `async def`, because the rows are read later in the tenant of its caller.
- The columns are the fields of the row class. Each row needs them as attributes.
- A text that starts with `=`, `+`, `-`, `@`, tab or a line break gets a `'` in front, so that a spreadsheet does
  not run it as a formula. Numbers and dates stay as they are.
- The parts are read in the caller's tenant, with the `only` rules of the route. Each part is its own read, so rows
  that change during a long download can show their old or new value.

Import:

- UTF-8, with or without BOM. The first line names the columns. Quotes and line breaks in a cell work.
- The row class is a dataclass, never a `Model`. Its limits (`MaxLen`, `Range`, `Literal`) are checked.
- An empty cell is `None` for `| None`, or else the default of the field.
- `sheet.rows` raises `CsvRejected` when any line is bad, so nothing is stored. `sheet.good` has the good rows.
- `CsvLimits(max_bytes=..., max_rows=..., max_columns=..., max_cell=..., max_errors=...)` sets the limits.
  The server's own body limit applies too.

A `@raw` route may now use the database: it runs in the caller's tenant, without a transaction. `add_all` is one
transaction by itself; for more writes open `db.transaction()`.

## Incoming webhooks

```python
from dataclasses import dataclass

from vector2 import Db, unit
from vector2.webhooks import Delivery, GitHub, Stripe, webhook


@dataclass
class Charge:
    id: str
    amount: int


@dataclass
class ChargeData:
    object: Charge


@dataclass
class StripeEvent:
    id: str
    type: str
    data: ChargeData


@dataclass
class Push:
    ref: str


@unit
class Billing:
    db: Db

    @webhook(path="/stripe", sender=Stripe)
    async def paid(self, event: StripeEvent) -> None: ...

    @webhook(path="/github", sender=GitHub)
    async def pushed(self, event: Push, delivery: Delivery) -> None: ...
```

```toml
[stripe]        # and [github]
```

```sh
vector secrets set stripe.secret
vector secrets set stripe.old_secret     # only while you replace the secret
vector db migrate                        # the table webhook_receipts
```

- The signature is checked over the exact bytes, in constant time. Stripe also has a time window (`tolerance`,
  300 seconds).
- The class takes only the fields it names; other fields of the event are ignored.
- Each event is handled once, also when two deliveries arrive together. The receipt and your writes are one
  transaction. When the handler raises, both are undone and the sender sends it again.
- Answers: 200 handled (or before), 401 bad signature, 400 no event id, 413 too large (`max_bytes`, 1 MiB),
  422 the body does not fit the class, 503 the same event is being handled.
- A call has no caller, so there is no tenant. For a model with a tenant, read the tenant from the signed event and
  use `with unscoped():` from `vector2.data.tenant`, with the reason next to it.
- GitHub has no timestamp and does not sign its delivery id, so the body is remembered too: two events with the
  very same bytes are handled once.
- Receipts are kept for `keep_days` days, 30 by default, 4 to 3650 (`[stripe] keep_days = 30`). Each worker removes
  older ones once an hour. The senders of an app share the table, so the longest value counts. A sender sends an
  event again for some days only, so keep more days than that. Where the signature has no time (GitHub, and `Hmac`
  with an empty `timestamp_header`), somebody who has a copy of an old signed call can send it again after
  `keep_days`, and it is handled again. Set more days when that matters.
- One address may call a webhook 100 times a second, then it gets 429. `@webhook(..., rate=Rate(20, per="second"))`
  sets another rate, and `Access(rate=...)` counts when the mark has none. Behind a proxy, set `[proxy]`, or all
  calls count as one address.

Another sender that signs with HMAC-SHA256:

```python
from vector2.config.settings import settings
from vector2.webhooks import Hmac


@settings("acme")
class Acme(Hmac):
    signature_header: str = "x-acme-signature"   # sha256=<hex of "time.body">
    timestamp_header: str = "x-acme-time"        # "" when it has none
```

## A person's data

Say on the models what belongs to a person:

```python
from typing import Annotated

from vector2 import Model, Ref, Reply, command, key, query, unit
from vector2.userdata import ErasedReport, Personal, PersonalKey, UserData, UserDataCan


class Profile(Model, tenant=True):
    id: int = key()
    tenant_id: str
    user_id: Annotated[str, PersonalKey(erase="blank")]
    name: Annotated[str, Personal()]                    # becomes ""
    phone: Annotated[str | None, Personal()] = None     # becomes None


class Post(Model, tenant=True):
    id: int = key()
    tenant_id: str
    author: Annotated[str, PersonalKey(erase="delete")]


class Comment(Model, tenant=True):
    id: int = key()
    tenant_id: str
    post_id: Annotated[int, Ref(Post), PersonalKey(erase="delete")]   # goes with the post
    by: Annotated[str, PersonalKey(erase="delete")]


@unit
class People:
    data: UserData

    @query(path="/{user}/export", allow=UserDataCan.EXPORT)
    async def export(self, user: str) -> Reply:
        return await self.data.export(user)              # streamed JSON

    @command(path="/{user}/erase", allow=UserDataCan.ERASE)
    async def erase(self, user: str, dry_run: bool = False) -> ErasedReport:
        return await self.data.erase(user, dry_run=dry_run)
```

- `erase` is `"delete"`, `"blank"` (empties the `Personal` fields) or `"keep"` (for records you must keep).
- A `Ref` to a personal model needs a `PersonalKey` or `on_delete="set_null"`. Else the app does not start.
  It also does not start for a model without a tenant, without `erase=`, or with a blank value the column refuses.
- Erase is one transaction, in the caller's tenant only. Soft-deleted rows are included, and "delete" really
  removes them.
- Both calls check the permission themselves and ask the stored roles.
- Put the permissions in a role: `class Privacy(Role): can = UserDataCan.EXPORT, UserDataCan.ERASE`.

## SMS and push

```python
from vector2 import command, unit
from vector2.notify import Push, PushMessage, Sms


@unit
class Parcels:
    sms: Sms
    push: Push

    @command(path="/{id}/arrived", allow="parcels:write")
    async def arrived(self, id: int, phone: str, device: str) -> None:
        await self.sms.send(phone, "Your parcel is here")
        await self.push.send(PushMessage(device, "Parcel", "It is here"))
```

```toml
[sms]                                   # Twilio
account_sid = "AC00000000000000000000000000000000"
sender = "+15005550006"

[push]                                  # Firebase Cloud Messaging
project_id = "acme-app"
client_email = "push@acme-app.iam.gserviceaccount.com"
```

```sh
vector secrets set sms.auth_token
vector secrets set push.private_key     # the PEM text of the service account key
pip install cryptography                # only for push
```

- Add `SmsOutbox` and `PushOutbox` (from `vector2.notify`) to the app's units to send through the job queue
  (PostgreSQL), with 5 retries. Without them `send` calls the provider at once. A retry after a timeout can send
  a message twice.
- A number is in E.164 form, a text has up to 1,600 characters, a push message up to 4,000 bytes.
- Errors and logs have no number and no token.
- In tests: `App(Parcels, provide=[FakeSms(), FakePush()])`, then look at `.sent`.

## Not built

- CSV: other encodings, a header other than the field names, nested or list cells, import of very large files in
  parts (the file is held in memory), removing the `'` of an export on import.
- Webhooks: form-encoded GitHub bodies, Stripe thin events have no own class, signatures other than
  HMAC-SHA256.
- Personal data: global tables without a tenant, files in storage, copies in logs, caches and the audit log, two
  `PersonalKey` fields with different `erase`, references in a circle. Rows added while an erase runs can make it
  fail with 409; run it again.
- SMS and push: delivery reports, templates, push data fields, topics, several devices in one call.
