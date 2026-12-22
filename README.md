# Vector2API

A Python backend framework with a Rust engine. You write Python. Rust does the network, routing, validation, JSON and database work.

## Status

**Early development. Not usable yet.** There is nothing to install. The HTTP/3 engine and Python query handlers work on Linux. A first local speed comparison with Go is in [P05](.vector2docs/records/P05.md). It is a screening on WSL2, not a final claim.

## What we want to build

- FastAPI's simple start: types drive validation and docs.
- Spring Boot's structure: units, injection, transactions, with no hidden magic.
- NestJS's CLI: `vector new`, `vector add`, generators.
- Go's speed: HTTP/3 over QUIC first, a native query lane with no Python in the hot path.
- Kotlin-style coroutines and an automatic ORM.

## Planned API

This is the planned shape. It does not run yet.

```python
@unit                                  # /orders, from the class name
class Orders:
    db: Db                             # injected by type
    stock: Stock                       # another unit's public contract
    mail: Mail

    # Native lane, no Python. Only the caller's own tenant.
    recent = query(Order).where(Order.tenant == Caller.tenant).newest().page(100)

    @command(allow="orders:create")    # write: validated, one transaction
    async def create(self, new: NewOrder) -> Order:
        await self.stock.reserve(new.product, new.quantity)
        return await self.db.add(Order.of(new))

    @query
    async def summary(self, id: int) -> Summary:
        async with scope(deadline="2s") as s:
            order = s.start(self.db.get(Order, id))
            mails = s.start(self.mail.history(id))
        return Summary(order.value, mails.value)
```

## Docs

| Doc | Topic |
| --- | --- |
| [START.md](.vector2docs/START.md), [PHASES.md](.vector2docs/PHASES.md) | How work starts, status of every phase |
| [01-vision](.vector2docs/01-vision.md) | Problem and research |
| [02-architecture](.vector2docs/02-architecture.md) | Layers and crates |
| [03-performance](.vector2docs/03-performance.md) | Targets and benchmark method |
| [04-developer-api](.vector2docs/04-developer-api.md) | Units, query, command, job, stream |
| [05-engine](.vector2docs/05-engine.md) | Low-level engine design |
| [06-coroutines](.vector2docs/06-coroutines.md) | Scopes, deadlines, Flow |
| [07-transport](.vector2docs/07-transport.md) | QUIC, HTTP/3, later protocols |
| [08-orm](.vector2docs/08-orm.md) | Automatic ORM |
| [09-config-security](.vector2docs/09-config-security.md) | Config, secrets, auth |
| [10-cli-mcp-guard](.vector2docs/10-cli-mcp-guard.md) | CLI, MCP, agents |
| [11-pulse-testing](.vector2docs/11-pulse-testing.md) | Traces, profiler, tests |
| [12-packages-release](.vector2docs/12-packages-release.md) | Packages and release |
| [IDEAS](.vector2docs/IDEAS.md) | Every idea from the notes, mapped to a phase |

AI tools: read [AGENTS.md](AGENTS.md). License: see [LICENSE](LICENSE).
