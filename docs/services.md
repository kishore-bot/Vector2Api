# Services

One code base, one app for each service. The code of a feature is the same as
in a modular app: only `vector.toml` changes. The module `remote` is a trial.

```toml
[modules]
use = ["remote"]

[shape]
kind = "services"

[services.shop]
features = ["catalog", "orders"]
url = "https://shop.internal:9443"   # not the public port

[services.billing]
features = ["payments"]
url = ["https://billing-1.internal:9443", "https://billing-2.internal:9443"]
```

```sh
vector2 install remote
vector2 secrets services --flavor release   # an authority and one certificate per service
vector2 run --service billing
vector2 dev                       # every service, ports from [server] port upwards
```

Every feature is in exactly one service. The port in `url` is the listener for
services only; the public port is `[server] port` (`--port`). In dev the urls
must reach this computer, for example `https://127.0.0.1:9451`; write them in
the dev flavor of the file, with `features` too.

## Who may call

A feature names the features whose contracts it asks:

```python
orders = Feature(Orders, needs=("payments",))
```

A service may call a contract only when one of its features names the feature
of the contract. Without that the app does not start, and the other side
refuses the call.

## Certificates

`vector2 secrets services --flavor F` writes to `.vector/services/F`: `ca.crt`,
`ca.key` and `NAME.crt` with `NAME.key` for each service. Each flavor has its
own authority. A server gets `ca.crt` and its own
pair. **Keep `ca.key` away from servers**: whoever has it can speak for every
service. Outside dev a service does not start without its files; dev makes
them. They have no short end date: to replace them, remove the folder, make
them again and give every service the new files.

Both sides show a certificate (TLS 1.3, HTTP/2). Each call also carries a
statement signed with the key of the caller's certificate: the service, the
method, a hash of the arguments, the tenant, the user, the permissions, the
permission of the route and what is left of the deadline. It lives for seconds,
and a process runs a `@command` once for one statement. The token of the client never
leaves the first service.

The row rule `only` counts in the other service as in the first one: the name
of the route's permission travels, and each service looks up its own rule.
`Access(roles=..., rules=...)` must be the same in all services.

## When a call fails

| What happened | `@query` | `@command` |
| --- | --- | --- |
| The method surely did not run | sent again | sent again |
| Sent, and no answer came | sent again | `E_UNCERTAIN` |

At most three attempts, and repeats are at most a tenth of the calls. After five
failures in a row an address rests for two seconds. With several addresses the
less busy of two random ones gets the call. Errors of the method arrive as the
same classes. At most 8 calls can follow one another.

On the first call of each connection the caller compares the contract of the
other side with its own. A removed
or changed method, argument or field is refused with its name. An optional
argument added by the service that is called is fine. An optional field added to
an answer is refused too: deploy the caller first.

## Stored events

`@event(durable=True)` crosses services only through a [broker](brokers.md). A
split app does not start when a service sends such events and no broker in
`[events] forward` has `send`, or when it only reads them and no broker has
`receive`. A service that does both needs `receive` for the events of others;
that one is not checked.

The services may share one database or have one each. Each service keeps, delivers
and reads only its own events; `Flow[T]` of a stored type too. At the broker each
service is a reader of its own: its name is the `group` (NATS: `consumer`) with
`-SERVICE` behind it, such as `shop-billing`. RabbitMQ has no such name, and services
that read one queue share its messages. So give each service queues of its own, in
place of `receive`:

```toml
[rabbitmq.receive_of]
shop = ["shop.events"]
billing = ["billing.events"]
```

A service that is not named there reads nothing. A split app does not start with a plain
`receive`, with one queue for two services, or with a name that is no service. When the
whole app runs in one process it reads all of them.
An event from a program that runs without `--service` goes to the first service
that sees it.

## Flows

A `@query` of a contract may answer `Flow[T]`, where `T` is an `@event`
dataclass, `str`, `int` or `bool`. The items travel as they do in one process:
the reader's pace holds the sender. The end, an error with its class and a lost
line are different things: a flow that was cut raises `Unavailable`, it never
just ends. The deadline of the request holds until the first item; after it the
method may give nothing for `flow_idle` seconds, else the flow ends with
`DeadlineExceeded`. A slow reader holds only its own flow; one that nobody has
read for five minutes is closed. When a reader leaves, the method stops. A flow is sent again
only before the other service has accepted it. A service that stops ends its
open flows with `Unavailable`.

## Trace

With `[pulse]` on, a call carries the W3C `traceparent` of the request
inside its signed statement, and the called service records its part below it.
A header that a client writes is not passed on, and does not change what the
inside keeps. Update the services that are called before the ones that call: an
older one refuses the new statement.

## Settings

```toml
[remote]
# certs = ".vector/services/release"   # the folder with ca.crt and this service's
                                      # pair; without it: .vector/services/FLAVOR
host = "0.0.0.0"               # the address of the listener for services
max_message = 1048576          # bytes of one call and of one answer
max_inflight = 64              # calls at once for each other service
max_flows = 32                 # open flows at once for each other service, up to 256
flow_idle = 60                 # seconds without an item after the first one
```

## Not there yet

- `@on_start` cannot call another service, and neither can a command of a module
  that runs without the port.
- A call that arrived from another service never counts as a full account.
- A service runs with `[server] workers = 1`; start more copies instead.
- Services whose features need each other are a warning in `dev` and in `vector2
  check` ([circles](circles.md)). A method that calls back is not seen; the limit
  of 8 calls in a row ends it.
- The services of one app trust each other about who the caller is: a service that
  is broken into can name any user in the calls that its `needs` allows. Keep its
  key as you keep a password.
- An optional field that is added to an ANSWER is refused until both sides have it:
  update the service that asks first.
