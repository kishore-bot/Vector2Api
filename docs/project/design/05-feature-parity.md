# 05. Spring Boot, Go and FastAPI features, in a simpler form

Goal: everything a developer expects from these three, but with less code. Where they need a class, a config file or a library, Vector2API needs a type, a field or one word.

## Already built

| Feature | Spring Boot / Go / FastAPI | Vector2API | Status |
| --- | --- | --- | --- |
| Routes | `@GetMapping`, `http.HandleFunc`, `@app.get` | Routes from unit and method names | Built (P07) |
| Dependency injection | `@Autowired`, wire, `Depends` | Fields filled by type | Built (P07) |
| Validation | Bean Validation, validator, Pydantic | Types and `Annotated` | Built (P06, P18) |
| OpenAPI | springdoc, swag, built in | Generated, plus Postman and Bruno | Built (P39) |
| ORM and migrations | JPA and Flyway, GORM, SQLAlchemy and Alembic | `Model`, migrations from models | Built (P18, P21) |
| Transactions | `@Transactional` | Every command, by default | Built (P20) |
| Security | Spring Security, middleware, OAuth2 helpers | OIDC/JWT, permissions, tenants, SQL guard | Built (P24 to P26) |
| Profiles | Spring profiles | Flavors dev, uat, release | Built (P15) |
| Scheduling and jobs | `@Scheduled`, cron libraries, Celery | `@job`, schedules, retries, dead letters | Built (P35) |
| Events | `ApplicationEvent`, channels | `@event`, `publish`, `@listen` with an outbox | Built (P36) |
| Cache | `@Cacheable` | `@cached`, `invalidate` | Built (P37) |
| WebSocket, SSE | Spring WebSocket, gorilla, Starlette | Plus WebTransport and rooms | Built (P38) |
| gRPC, GraphQL | Spring gRPC/GraphQL, grpc-go, Strawberry | One router for all | Built (P40, P42) |
| Hot reload | DevTools, air, uvicorn reload | `vector dev` | Built (P14) |
| Test tools | Spring Test, httptest, TestClient | TestApp, test database, `vector test` | Built (P34) |
| Health checks | Actuator | Health endpoints | Built |

## Missing: the "Web basics" phase (After Linux, P57)

| Feature | Vector2API form |
| --- | --- |
| CORS | `[cors]` in `vector.toml`, strict by default |
| File upload and forms | A parameter typed `Upload` or `Form[...]`, streamed, with size limits |
| Cookies, sessions, CSRF | `session: Session` field, CSRF on by default for cookie logins |
| Compression | gzip, brotli, zstd, chosen by the client, on by default |
| Outgoing HTTP client | `http: Client` field with timeouts, retries, a circuit breaker and Pulse records |
| Metrics | `/metrics` in Prometheus format, only for an admin or a private port |
| Docker image, probes | `vector release --docker`, liveness and readiness endpoints |

## Missing: more (After Linux)

| Feature | From | Vector2API form |
| --- | --- | --- |
| Middleware | Filters, middleware chains | `@before` and `@after` on a unit or the app, typed, visible in `vector explain`. Order is explicit |
| Start and stop hooks | `@PostConstruct`, lifespan | `@on_start` and `@on_stop` functions, with a deadline |
| API versioning | Spring, FastAPI routers | `@unit(version=2)`, old versions listed with an end date |
| Rate limiting per user | Bucket4j, middleware | `@query(rate="10/min")`, stored in PostgreSQL or Redis |
| Translations (i18n) | MessageSource | Messages in `locales/*.toml`, chosen from the request |
| Own user accounts | Spring Security | `vector add accounts`: password hashing (Argon2), sign-up, reset, MFA, passkeys |
| Feature flags | Togglz, LaunchDarkly | `flags: Flags` field, values in `vector.toml` or the database |
| Service discovery, config server | Spring Cloud | Not needed in the monolith shapes. The services shape gets a service list in `vector.toml` |
| Admin actions | Actuator endpoints | `vector admin` commands over an authenticated channel |
| Webhooks out | Libraries | `@webhook` events, signed, retried through jobs |
| Audit log | Spring Data auditing, Envers | `audit=True` on a model: who changed what and when |
| Soft delete, timestamps | JPA callbacks | Field types `Deleted`, `Created`, `Updated` |
| Bulk import and export | Batch frameworks | `@batch` jobs in chunks, restartable |

## How "simpler" is checked

Each feature in this file gets the same test before it becomes a phase:

1. A side-by-side example: Spring Boot, Go, FastAPI and Vector2API doing the same thing.
2. Vector2API needs fewer lines, and no extra class or config file.
3. The behaviour is visible in `vector explain` and can be changed in one place.
