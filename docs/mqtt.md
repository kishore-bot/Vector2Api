# MQTT

The module `mqtt` speaks MQTT 5. [Stored events](events.md) go out to a broker,
and a method takes messages of devices and other systems.

```bash
vector2 install events jobs mqtt
vector2 migrate
```

It needs a database; `[mqtt]`, `[events]` and `[jobs]` use the same `[db]` entry.
The broker must support MQTT 5 with shared subscriptions.

```toml
[modules]
use = ["postgres", "jobs", "events", "mqtt"]

[events]
forward = ["mqtt/out"]          # every stored event goes to the broker

[mqtt]
servers = ["broker.example:8883"]
user = "shop"                   # password: vector2 secrets set mqtt.password
send = "shop/events/{type}"     # leave out to only receive
tenants = ["orders/acme/#=acme", "orders/beta/#=beta"]

[mqtt.meters]                   # the sender class Meters
kind = "mqtt"
tenant = "acme"
```

## Take messages

```python
from dataclasses import dataclass

from vector2 import unit
from vector2.mqtt import Delivery, Signed, on_message


class Meters(Signed):
    pass


@dataclass
class Reading:
    meter: int
    value: float


@unit
class Metering:
    readings: Readings

    @on_message("meters/+/reading", sender=Meters)
    async def reading(self, reading: Reading, delivery: Delivery) -> None:
        await self.readings.add(reading)
```

The method takes the message as a dataclass, may take `delivery: Delivery`, and
takes injected values. It has no `Caller`, and `allow=` and `rate=` are refused.
The payload is JSON of at most 32 KiB; fields that the dataclass does not name
are left out. A topic filter uses `+` for one level and `#` for the rest. Two
methods, or a method and `receive`, must not be able to get the same topic.

## Who may send

Every method says it: `sender=` or `public=True`.

### A signed sender

The secret is in the vault, at least 32 characters:

```bash
vector2 secrets set mqtt.meters.secret
```

```toml
[mqtt.meters]
kind = "mqtt"
tenant = "acme"                 # or "" for no tenant
# tenants = ["meters/a1/#=acme", "meters/b7/#=beta"]   # instead of tenant
# tolerance = 86400             # seconds; at most half of keep_days
```

While you change a secret, set the old one as `mqtt.meters.old_secret`.

With `tenants`, whoever holds the secret may send for every tenant of the list.
Devices that must not speak for each other get a sender class each, with one
`tenant`.

The device sets three user properties: `v2-id` (its own id of the message, up to
128 bytes, the same when it sends it again), `v2-time` (seconds since 1970) and
`v2-signature`. The signature is HMAC-SHA256, in hex, over topic, id, time and
payload, each with its length before it as 8 bytes, little end first:

```python
import hashlib, hmac, time, uuid


def signed(secret: str, topic: str, payload: bytes) -> list[tuple[str, str]]:
    id, now = uuid.uuid4().hex, str(int(time.time()))
    parts = (topic.encode(), id.encode(), now.encode(), payload)
    text = b"".join(len(part).to_bytes(8, "little") + part for part in parts)
    mac = hmac.new(secret.encode(), text, hashlib.sha256).hexdigest()
    return [("v2-id", id), ("v2-time", now), ("v2-signature", mac)]
```

A message that waited longer than `tolerance` is dropped.

### Unsigned messages

`public=True` takes what anyone who may publish to the topic sends. The tenant is
the one that `[mqtt] tenants` gives the topic; a topic without an entry is
dropped, and `"sensors/#="` is no tenant.

The device chooses the topic. The map only says which tenant a topic belongs to,
so **the access rules of the broker must keep each device to its own topics**.

## What holds

- **Stored, then acknowledged.** The job of a method is stored before the broker
  gets PUBACK. A database that is down leaves the message with the broker or the
  process, unacknowledged. This needs QoS 1: a message published with QoS 0 can
  be lost.
- **At least once.** The method runs as a job, with `retries` (5) tries after the
  first; a call that keeps failing is in `vector2 jobs dead`. Make it safe to run
  twice with `delivery.id`.
- **Once by `v2-id`.** With a sender id a message is taken once for its topic,
  sender and tenant, for `keep_days`. Without one (`delivery.sent_id` is false) a
  message that the broker sends again runs again; `delivery.again` is the DUP
  flag, which is a hint and no more.
- A message that can never be taken (no or wrong signature, no tenant, wrong
  type, too large, no method) is acknowledged and dropped, with a log line that
  has no data.
- The order of messages is not kept: methods run side by side.

## Events in and out

`send` and `receive` work as for the other [brokers](brokers.md): `send` is a
topic (`{type}` is the event type), and `receive` lists topic filters from which
CloudEvents come in as events, with `accept` and `tenants` or `secret`. Headers
travel as user properties. Keep the topics of `send` out of the filters of your
own methods.

## Processes and the broker's session

Each process connects with its own client id, `CLIENT_ID-0`, `-1` and so on, the
same again after a restart, so the broker keeps what was not acknowledged for
`session_expiry` seconds. All processes read through one shared subscription
`$share/GROUP/FILTER`: each message goes to one of them.

- Without `client_id` it is made from the machine name and the app folder. Set
  `client_id` to another value on each machine that has the same two, or the
  broker disconnects one for the other, again and again.
- Two apps on one broker that must both get a topic need two values of `group`. So
  outside `dev` an app that receives must set it.
- A process finds its number by a lock file in `.vector/mqtt/` of the app folder,
  which only its user may read. Two apps that you give the same `client_id` on one
  machine do not see each other's files: give each its own.
- A container often gets a new machine name each time. Give each replica a fixed
  `client_id` of its own. Where the app folder cannot be written (a read-only
  container) the files are in its temp folder.
- A process removes the subscriptions of an earlier version when it connects
  again. It knows them from a file in `.vector/mqtt/`; if that folder was
  removed, they stay until the session ends, and can deliver a second copy or
  take messages that no method has (those are dropped).
- When you run fewer processes than before, what the broker holds for the ones
  that are gone is the broker's to move or to drop.
- While no process is connected, whether messages are kept is up to the broker.

## Settings

The settings of all [brokers](brokers.md) (TLS is on; `ca_file`, `max_open`,
`keep_days` and the rest), and:

```toml
[mqtt]
# client_id = "shop-web-1"
group = "shop"            # the name of this app; "vector2" in dev without it
session_expiry = "86400"  # 60 to 604800 seconds, in quotes
workers = 8               # methods at once in one process
retries = 5
```

The broker is not asked to deliver retained messages, and packets over 96 KiB are
not delivered to the app.
