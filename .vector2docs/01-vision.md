# 01 Vision

## Problem

Python is easy to write but slow to serve. Go is fast to serve but has fewer high-level tools. Big Python frameworks lose structure as they grow. Big Java and Node frameworks hide behavior behind magic.

Vector2API goal: one framework where you write Python, and a Rust engine serves it. The engine handles QUIC, HTTP/3, routing, validation, JSON and database work.

## What we want

| From | Keep |
| --- | --- |
| FastAPI | Types drive validation and docs. Easy start |
| Spring Boot | Structure, injection, transactions |
| NestJS | CLI and generators, modules |
| Go | Speed, small deploy, simple |
| Kotlin | Scopes, deadlines, cancellation, Flow |
| (new) | An automatic ORM. AI agents as first-class users |

## What developers love and hate

Most sources below are opinion articles, reviews or issue threads, not surveys. Only the Go source is a real survey. Opinion is labelled. No number here is ours.

### FastAPI

| Finding | Type | Source |
| --- | --- | --- |
| As projects grow: weak structure, duplication, circular imports | Opinion | [SitePoint](https://www.sitepoint.com/problems-and-solutions-with-fast-api-servers/) |
| A popular best-practices repo exists because the framework gives no enforced layout | Community repo | [fastapi-best-practices](https://fr.github.com/zhanymkanov/fastapi-best-practices) |
| Argument that `Depends` is not full dependency injection (though overrides allow swapping) | Opinion | [Habr](https://habr.com/en/articles/867040) |

Fix here: enforced unit boundaries ([02](02-architecture.md)), injection by type ([04](04-developer-api.md)).

### Spring Boot

| Finding | Type | Source |
| --- | --- | --- |
| Hidden "magic" is a reason some senior engineers avoid it | Opinion | [Stackademic](https://blog.stackademic.com/why-senior-engineers-avoid-spring-boot-magic-2b2d7c3a78cf) |
| In the 2020 State of Spring report, startup time (34%) and memory (25%) were focus areas. The data is old | Vendor survey | [VMware report](https://www.vmware.com/docs/vmw-the-state-of-spring) |
| A user review says auto-configuration and dependency conflicts are hard to debug | Review | [G2](https://www.g2.com/products/spring-io) |

Fix here: `vector explain` shows why each thing exists. The plan is compiled at startup, and errors name the fix.

### NestJS

| Finding | Type | Source |
| --- | --- | --- |
| Circular dependencies are common enough that the docs teach `forwardRef()` | Official docs | [NestJS docs](https://docs.nestjs.com/v6/fundamentals/circular-dependency) |
| Opinion: `forwardRef` hides deeper design problems | Opinion | [dev.to](https://dev.to/smolinari/nestjs-circular-dependency-hell-and-how-to-avoid-it-4lfp) |
| A request for an official way to handle circular references in ESM | Issue | [nestjs/graphql #2568](https://github.com/nestjs/graphql/issues/2568) |

Fix here: a cycle is a startup error that prints the path. No `forwardRef`.

### Go

| Finding | Type | Source |
| --- | --- | --- |
| 91% satisfied in the 2025 survey. Challenges include error handling, missing language features and finding trustworthy modules | Survey | [Go blog](https://go.dev/blog/survey2025) |
| Error handling is a repeated top challenge across years | News report | [InfoWorld](https://www.infoworld.com/article/3696357/biggest-golang-challenges-are-error-handling-and-learning-go-developers-say.html) |

Fix here: typed errors with codes, and curated `vector add` packages.

### Summary table

| Framework | Keep | Fix |
| --- | --- | --- |
| FastAPI | Types, easy start | Structure, circular imports |
| Spring Boot | Structure, transactions | Hidden magic, startup cost |
| NestJS | CLI, modules | Cycles, provider boilerplate |
| Go | Speed, simplicity | Errors, module trust |

## Honest limits

- Python handler logic runs at Python speed. Heavy logic goes to the native lane or a native extension.
- Memory will probably exceed Go's. Target: 40 MiB per worker (a target, not measured).
- Go over plain HTTP/1.1 may still beat any HTTP/3 server on small local requests. We report that row too.
- Old HTTP/1.1 numbers (Go 52,910, bare Rust 108,426, FastAPI 5,119, Vector Time 3,577 req/s at 8 clients, one CPU, no TLS) are **history only**. They do not apply to HTTP/3.

## What we will not build (now)

| Not building | Why |
| --- | --- |
| Controller, service and repository layers | Units replace them |
| A mandatory `.env` file | `vector.toml` and the vault replace it |
| Our own Git, IDE or cloud | Integrate, do not reinvent |
| A paid or account-bound tool | Local, offline, free use is a rule |
| Windows and macOS (before P48) | Linux first |
| A proprietary test or API format | Use OpenAPI, Postman, Bruno |
| A user interface or server-side rendering | Backend only. Any frontend can call the API. Docs of an app are files |

Licence choice is open. The notes lean to Apache 2.0 or MIT. See [IDEAS.md](IDEAS.md).
