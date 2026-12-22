# 07. Data and storage: one way to connect, any provider

**Status: New, after Linux.** Today: PostgreSQL only, through `Db` (Built, P17 to P23).

## The idea: ports and adapters, hidden from the developer

The developer writes against one type. `vector.toml` says which provider is behind it. Changing provider changes the config, **never the app code**.

| Type (port) | Providers (adapters) |
| --- | --- |
| `Db`, `Repo[T]` | PostgreSQL (Built). Later MySQL, SQLite, MongoDB |
| `Storage` | Local disk, S3 (and S3-compatible: MinIO, Cloudflare R2), Google Cloud Storage, Azure Blob |
| `Cache` backend | Worker memory (Built, P37). Later Redis or Valkey |
| Event relay | Test double (Built, P36). Later Kafka, RabbitMQ, NATS, Redis Streams |

## Built-in repository: `Repo[T]`

Every model gets a repository for free. No class to write.

```python
@unit
class Orders:
    orders: Repo[Order]

    @query(allow="orders:read")
    async def one(self, id: int) -> Order:
        return await self.orders.get(id)

    @query(allow="orders:read")
    async def recent(self) -> list[Order]:
        return await self.orders.find(status="open").newest().page(50)
```

| Method | Does |
| --- | --- |
| `get(id)` | One row, or `NotFound` |
| `find(**fields)` | A query builder, filtered by the fields |
| `add(row)`, `add_all(rows)` | Insert, one or many |
| `save(row)` | Update with the version check (P20) |
| `remove(row)` | Delete, or soft delete when the model has a `Deleted` field |
| `count(**fields)`, `exists(**fields)` | Quick checks |

The tenant filter, permissions, transaction and SQL guard work exactly as with `Db`.

### Custom queries: a repository class only when needed

```python
@repo
class OrderRepo(Repo[Order]):
    async def late(self) -> list[Order]:
        return await self.find(status="open").where(Order.due < now()).all()
```

A unit asks for `orders: OrderRepo` instead of `Repo[Order]`. This is the only base class in the design, and it adds methods only. It can't change how saving or the tenant filter works.

## More databases

| Database | Plan |
| --- | --- |
| PostgreSQL | Stays the first and fullest. Jobs, events, cache, AI ledger and RAG need it |
| SQLite | For tests, small tools and edge devices. Same `Model` and `Repo[T]` |
| MySQL / MariaDB | Same `Model` and `Repo[T]`. Features PostgreSQL alone has (pgvector, row-level security) are refused at startup with a clear message |
| MongoDB | Documents through `Repo[T]` and `find`. No joins. Migrations become index and validation updates |

`vector db explain` shows which features the chosen database supports.

## Storage: S3, GCS, Azure, local

```python
@unit
class Photos:
    files: Storage

    @command(allow="photos:upload")
    async def upload(self, photo: Upload) -> FileRef:
        return await self.files.put("farms/photos", photo)

    @query(allow="photos:read")
    async def link(self, ref: FileRef) -> str:
        return await self.files.signed_url(ref, expires="10m")
```

```toml
[storage]
provider = "local"
path = ".vector/files"

[release.storage]
provider = "s3"            # or "gcs", "azure"
bucket = "shop-files"
region = "ap-south-1"
# credentials come from the secret backend or the cloud's own identity, never from this file
```

| Feature | How |
| --- | --- |
| Same API for all providers | `put`, `get`, `open` (stream), `delete`, `list`, `signed_url`, `exists` |
| Tenant isolation | Each tenant gets its own prefix. A tenant can't read another tenant's files, even with a guessed name |
| Big files | Streaming and multipart upload, resumable, with size limits |
| Safety | Content type checked, file names cleaned, optional virus scan hook |
| Tests | `local` and an in-memory provider, so tests need no cloud |
| Moving providers | `vector storage copy --from local --to s3` |
| Pulse | Every file call is recorded with time and size, never the content |

## Rules

- A provider is chosen only in `vector.toml`. Code that imports a provider library directly is flagged by Guard.
- Cloud credentials come from the secret backend ([04](04-config-security.md)) or the platform's identity (IAM roles, workload identity). Never from `vector.toml`.
- Each adapter passes the same shared test suite before it is called supported.
