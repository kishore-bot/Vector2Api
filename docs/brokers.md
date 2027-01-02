# Brokers

[Stored events](events.md) can go to NATS JetStream, Kafka, RabbitMQ or Redis
streams, and messages from there can come in as events. Each broker is its own
module.

```sh
vector2 install events nats      # or kafka, rabbitmq, redis
vector2 migrate                  # one table of ids for each broker
```

```toml
[modules]
use = ["postgres", "events", "nats"]

[events]
forward = ["nats/out"]           # every stored event goes to the broker

[nats]
servers = ["broker.example:4222"]
user = "shop"                    # the password is a secret, see below
send = "shop.{type}"             # {type} is the name of the event class: shop.Paid
receive = ["billing.paid"]       # where messages come from
accept = ["Paid"]                # the only event types that may come in
tenants = ["billing.*=acme"]     # source = tenant; "news=" is no tenant
stream = "BILLING"               # nats only
```

```sh
vector2 secrets set nats.password --flavor release
vector2 secrets set nats.secret --flavor release   # 32 characters or more: signs and checks
```

A secret written in `vector.toml` stops the start.

`send` alone only sends; `receive` alone only receives. A name in `forward`
without `send` collects deliveries that nothing takes.

## What holds

- **At least once out.** A delivery is done only after the broker confirmed the
  message. While the broker cannot be reached no try is used. A message that the
  broker refuses is tried up to 21 times and is then dead (`vector2 events
  dead`).
- **Once in.** A message is stored once by tenant, CloudEvents `source` and
  `id`, in one transaction with its event, and settled at the broker after that.
  Ids are remembered for `keep_days`. The event has a new `event_id()`.
- A message must be a CloudEvent in JSON (structured mode) with `data` of at
  most 64 KiB and a type that is in `accept`. Anything else is dropped with a
  log line that has no data (NATS: terminated; RabbitMQ: the dead-letter
  exchange of the queue, if it has one; Kafka and Redis: passed over).
- **Tenants.** With a good signature (headers `v2-tenant`, `v2-key`,
  `v2-signature`) the tenant of the message counts. A wrong signature drops it.
  Without one, `tenants` decides. A tenant header alone is never believed.
- What came in through a broker is not sent out through it again, and what an
  app sent is not taken in again by it.
- Order: none promised. Kafka keeps the order of a partition.
- While the broker is down, its waiting events have a limit of their own,
  `[events] max_forward` for each tenant. When it is reached, commands of that
  tenant that send events are refused. Raise it for long outages.

## Settings of all brokers

```toml
database = ""        # the same as [events] database
servers = ["host:port"]   # needed; no login in an address
# user = "..."       # with the secret password
tls = true           # false only on purpose; a password then only to localhost
# ca_file = "ca.pem" # from the app folder; see below
# send = "..."
receive = []
accept = []
tenants = []
max_open = 16        # unsettled messages in one process, 1 to 100
send_timeout = 10    # seconds, 1 to 30 (Kafka: 3 or more); well below [events] lease
keep_days = 7
```

`ca_file` replaces the certificate authorities of the system; in RabbitMQ it is
added to them.

Leave a setting out to have its default. The app starts also when the broker is
down; the connection is tried again with growing pauses.

## Each broker

| Module | `send` is | `receive` names | Own settings |
| --- | --- | --- | --- |
| `nats` | a subject of a stream | subjects of `stream` | `stream`, `consumer` |
| `kafka` | a topic | topics | `group`, `sasl` ("plain", "scram-sha-256", "scram-sha-512") |
| `rabbitmq` | a routing key | durable queues, declared | `vhost` ("/"), `exchange` ("") |
| `redis` | a stream | streams | `group`, `maxlen` (a number in quotes, such as "100000"; without it a stream is never cut) |

**`group`, for `nats` `consumer`, is the name of your app among the readers.**
Programs with the same name share the messages: each message goes to one of them. That
is right for the processes of one app and wrong for two apps, which would each get a
part. So outside `dev` an app with `receive` must set it (`dev`: "vector2"). A new name
starts anew: Kafka and Redis read the topic from its beginning, NATS as the stream says.
An app that ran without the setting goes on where it was with "vector2".
In a [split app](services.md) each service adds its name: `shop-billing`. RabbitMQ has no
such name: there each service has [queues of its own](services.md#stored-events).

Make streams, topics, exchanges and bindings yourself. RabbitMQ: a queue that
is there with other arguments (such as a quorum queue) is refused at the
declaration. Redis: how safe a confirmed entry is depends on the persistence of
the server, and names of processes that ended stay in the group.
