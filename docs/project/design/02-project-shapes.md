# 02. Project shapes: monolith, modular monolith, modular microservices

**Status: After Linux.** Today `vector new` makes one shape: one folder per feature with `models.py`, `schemas.py` and `unit.py` (Built, P13).

## The idea

The developer picks a shape when the project starts, and can change it later **without rewriting the business code**. The unit code is the same in all three shapes. Only the borders between features change.

```text
vector new shop --shape monolith      # one app, features call each other freely
vector new shop --shape modular       # one app, features talk only through contracts
vector new shop --shape services      # each feature can run as its own service
```

| Shape | When to use it | Calls between features | Database |
| --- | --- | --- | --- |
| **MVVM monolith** | Small team, first version | Direct calls | One database |
| **MVVM modular monolith** | Growing app, several teams | Only through unit contracts (P08). A call to private code fails at startup | One database, one schema per module |
| **MVVM modular microservices** | A feature needs its own scaling or release | The same contracts, sent over gRPC or HTTP/3 | One database per service |

## MVVM inside each feature

The same roles in every shape:

| File | MVVM role | Holds |
| --- | --- | --- |
| `models.py` | Model | Tables (`Model` classes) |
| `schemas.py` | ViewModel | What a request sends and an answer returns |
| `unit.py` | View | The routes and their logic |
| `repo.py` | (optional) | Custom queries, only when `Repo[T]` is not enough |
| `events.py`, `jobs.py` | (optional) | Events and background work of the feature |
| `tests/` | | The feature's own tests |

## Folder layouts

**Monolith and modular monolith:**

```text
shop/
  features/
    orders/     models.py  schemas.py  unit.py  events.py  tests/
    payments/   ...
  native/       Rust, C or C++ extensions
  vector.toml
```

**Modular microservices:**

```text
shop/
  services/
    orders/     features/orders/ ...   vector.toml
    payments/   features/payments/ ... vector.toml
  contracts/    shared unit contracts and events (generated, checked)
  vector.toml   the shared settings and the service list
```

## The same code in every shape

```python
@unit
class Orders:
    payments: Payments          # a contract, never the class itself

    @command(allow="orders:create")
    async def place(self, item: str) -> Order:
        ...
        await self.payments.charge(order.id)
```

- **Monolith:** `self.payments.charge` is a normal Python call.
- **Modular monolith:** the same call, but Vector2API checks that only the contract is used.
- **Microservices:** the same call becomes a gRPC or HTTP/3 request with a deadline, retries, a circuit breaker, the caller's identity and the tenant. The developer writes nothing extra.

Events work the same way: in one process they use the P36 outbox, and between services they use the relay to a broker (P36 interface, brokers in [09](09-protocols.md)).

## Commands (New)

| Command | Does |
| --- | --- |
| `vector new --shape ...` | Creates the chosen layout |
| `vector g feature orders` | Adds a feature folder with the MVVM files |
| `vector split orders` | Moves a feature from a modular monolith into its own service, with its tables and contracts |
| `vector join orders` | The opposite: brings a service back into the monolith |
| `vector explain --borders` | Shows every call between features and flags the ones that break the shape's rules |

## Rules that keep the shapes honest

- A feature never imports another feature's private files. Guard and startup check it.
- Cycles between features fail at startup with the path (Built, P08).
- In the services shape, each service owns its tables. Reading another service's table is refused.
- Splitting a service needs data moved. `vector split` writes a reviewed migration plan, it never moves data silently.
