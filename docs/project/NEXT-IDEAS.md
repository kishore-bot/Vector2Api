# Next ideas: what developers need, and what research says

Written on 24 December 2026. Votes, points and views were read on that day from the GitHub, Stack Overflow and Hacker News APIs. They count people who care, not people who agree with our answer.

"Source" means that the page or paper says it. "Our view" is our own judgement.

Completed items have passed their focused checks. See the
[P86 record](records/P86.md) for phase-wide validation and release status.

## 1. The next steps, in order

| # | Step | Why | Size |
| --- | --- | --- | --- |
| 1 | ✅ **Completed.** Load a row with its children in one query | Our ORM sent about six queries where the Go and FastAPI todo servers send one (part 5) | M |
| 2 | ✅ **Completed.** Show the statements of a request and set a query budget in tests | The SQL log question for Spring has 748,000 views; hidden relation queries are the top async SQLAlchemy question | S |
| 3 | ✅ **Completed.** A rate limit for each caller on a route | FastAPI users add `slowapi` (2,073 stars). Vector previously provided app-wide per-tenant rate limits | M |
| 4 | ✅ **Completed.** A guide "From FastAPI", with one real project | "How to structure a FastAPI project": 90 votes, 118,000 views. The official template has 46,537 stars | S |
| 5 | ✅ **Completed.** Rules for tool arguments and approved description hashes | "The S in MCP stands for Security": 730 points. Papers P1 to P3 | M |
| 6 | ✅ **Completed.** Tests made from the OpenAPI document (`vector test --fuzz`) | P6 found 755 bugs in 14 of 16 services with this method | M |
| 7 | ✅ **Completed.** Opt-in error answers in the RFC 9457 form | Asked for in FastAPI (12 votes); a web standard | S |
| 8 | ✅ **Completed.** A route concurrency limit that follows its latency | P4 and P5. Only useful for apps with much traffic | L |

✅ **Completed.** The Linux release smoke probe checks a fresh HTTPS connection and
records readiness and peak memory.

Our view on the order: 1 to 4 help every user in the first week. 5 fits what makes this project different. 8 waits until somebody has that problem.

## 2. What developers ask for

| Need | Source | We have today | Status |
| --- | --- | --- | --- |
| Understand a refused request | [Error 422 with POST](https://stackoverflow.com/questions/59929028): 128 votes, 347,000 views | `400 E_VALIDATION` with a sentence for each field | ✅ Common errors in the [FastAPI guide](../dev/from-fastapi.md#common-request-errors). |
| Know why requests wait for each other | [Runs calls in serial](https://stackoverflow.com/questions/71516140): 118 votes; [background task blocks others](https://stackoverflow.com/questions/67599119): 77 votes | `@on(blocking)`, `@on(cpu)`; `vector dev` names code that holds up the event loop (`runtime/watch.py`) | ✅ Blocking work explained in the [FastAPI guide](../dev/from-fastapi.md#keep-blocking-work-off-the-event-loop). |
| A clear project structure | [Best practices for structure](https://stackoverflow.com/questions/64943693): 90 votes, 118,000 views | `vector new --shape`, `vector g unit`, `vector split` | ✅ A unit-by-unit migration in the [Shop example](../dev/from-fastapi.md). |
| One class for the API and the database | [Bridge Pydantic with SQLAlchemy](https://github.com/fastapi/fastapi/issues/214): 83 reactions; [Oxyde, an ORM with a Rust core](https://news.ycombinator.com/item?id=47364260): 155 points. One comment there: "I've wasted so many hours keeping API schemas and ORM models in sync" | `Model` is both; `Repo[T]` | ✅ Covered in the [README](../../README.md). |
| Change only some fields | [Make every field optional](https://stackoverflow.com/questions/67699451): 82 votes, 177,000 views | `query(Order).update(Order.status)` makes a `PATCH` | ✅ Handwritten draft `PATCH` in the [Shop example](../dev/from-fastapi.md#run-the-same-example). |
| Routes as classes | [Class-based views](https://github.com/fastapi/fastapi/issues/270): 71 reactions | `@unit` classes | ✅ Available through `@unit`. |
| Sessions | [First-class sessions](https://github.com/fastapi/fastapi/issues/754): 123 reactions | `[sessions]`, see "Sessions" in `docs/dev/routing-and-web.md` | ✅ Available through `[sessions]`. |
| The QUERY method | [QUERY and RFC 10008](https://github.com/fastapi/fastapi/discussions/15839): 34 votes, the most for a FastAPI discussion since 2025 | `@query` with a body answers QUERY | ✅ Available through `@query` with a body. |
| HTTP/3 | [Granian: HTTP3](https://github.com/emmett-framework/granian/issues/550): 7 reactions | The default | ✅ Enabled by default. |
| A file or upload next to JSON | [File and JSON body](https://stackoverflow.com/questions/65504438): 84 votes, 115,000 views | Uploads, see `docs/dev/routing-and-web.md` | ✅ Documented and tested in a [single multipart request](../dev/from-fastapi.md#extra-parts-and-durable-work). |
| See the SQL | [Log SQL in Spring Boot](https://stackoverflow.com/questions/30118683): 557 votes, 748,000 views | `vector db explain` for one page | ✅ `vector dev --sql` prints redacted statement shapes. |
| Relations without hidden queries | [Relationships with async SQLAlchemy](https://stackoverflow.com/questions/70104873): 27 votes | `Repo.linked` loads in groups | ✅ `Db.load` uses one statement on all five backends. `TestApp.queries` can enforce a query budget. |
| Settings from a `.env` file | [Spring issue](https://github.com/spring-projects/spring-boot/issues/24229): 75 reactions; [Nest question](https://stackoverflow.com/questions/63285055): 203,000 views | `vector.toml`, flavors and an encrypted vault | **Out of scope.** Settings use `vector.toml`, flavors and the encrypted vault. |
| Work that survives a restart | Hacker News: [pg_durable](https://news.ycombinator.com/item?id=48414367) 474 points, [SQLite engine](https://news.ycombinator.com/item?id=45992316) 178, [Absurd](https://news.ycombinator.com/item?id=45797228) 169 | Jobs and sagas in PostgreSQL | ✅ [Job recovery guide](../dev/background.md#recover-a-job-after-a-worker-exits) with a verified worker-restart example. |
| Safe tools for agents | [The "S" in MCP](https://news.ycombinator.com/item?id=43600192): 730 points; [a mail server with a back door](https://news.ycombinator.com/item?id=45395957): 308 points | Approvals, audit log, sandbox, `vector guard` | ✅ Argument rules, human approval and approved remote description hashes. |
| Less memory, faster start | FastAPI: [memory growth](https://github.com/fastapi/fastapi/discussions/14742) 20 votes, [startup time](https://github.com/fastapi/fastapi/discussions/16110) 12 votes | Measured in Test 3 | ✅ The release smoke probe records readiness time and peak RSS. |
| A project that will not stop | FastAPI: [slow development](https://github.com/fastapi/fastapi/discussions/3970) 88 votes, the most of all discussions; [find maintainers](https://github.com/fastapi/fastapi/issues/4263) 87 reactions | One maintainer | **Ongoing.** Public roadmap and issue follow-up. |

## 3. Papers

[P88](records/P88.md) reviews the full text of P7, P8 and P9 and links to
newer research. It records the HTTP transport measurements and the
decisions to keep process workers and defer semantic response caching.

For P1 to P6 the abstract was read, not the full text. All numbers are the authors' own, on their setup.

The papers are research references. These ticks refer to the related
Vector2API work verified in [P86](records/P86.md):

- ✅ P1–P3 informed tool argument rules and approved description hashes. The
  tests used local fakes.
- ✅ P4–P5 informed the route admission work. Vector uses its own
  latency-based concurrency limit.
- ✅ P6 informed Vector's own OpenAPI contract generator.
- ✅ P8 led to the transport measurements of [P88](records/P88.md) and a larger
  HTTP/2 upload window.
- **Research only.** P7 covers free-threaded Python and P9 covers semantic
  caching. P88 explains why neither is built.

**Agents and tools**

- **P1. Progent: Securing AI Agents with Privilege Control**, 2025, [arXiv 2504.11703](https://arxiv.org/abs/2504.11703). Rules on tool names and arguments, checked by fixed code for each call. A rule may get narrower by itself; a wider rule needs a person. This is the best base for step 5.
- **P2. MCPTox**, 2025, [arXiv 2508.14925](https://arxiv.org/abs/2508.14925). Attacks hidden in tool descriptions: 1,348 cases from 45 real MCP servers. The attack worked in 72.8% of the cases on the weakest agent, and models refused in less than 3%. The cases can be our test set.
- **P3. Semantic Attacks on Tool-Augmented LLMs**, 2025, [arXiv 2512.06556](https://arxiv.org/abs/2512.06556). Covers a "rug pull": a tool changes its description after somebody accepted it. Unsafe calls fell from up to 36% to 15% with all defences on. So a hash helps, and it is not enough alone.

**Overload and retries**

- **P4. Rajomon**, NSDI 2025, [USENIX](https://www.usenix.org/conference/nsdi25/presentation/xing). Each API has a price that rises under load; requests with too few tokens are dropped early. 78% lower tail latency and 45% more useful work than other methods, on up to 140 cores.
- **P5. RetryGuard**, 2025, [arXiv 2511.23278](https://arxiv.org/abs/2511.23278). Controls retries for each service with a model of load and cost. In its simulations it beats backoff, jitter and also fixed retry budgets. So a simple budget is a first step, not the final answer.

**Testing**

- **P6. Deriving Semantics-Aware Fuzzers from Web API Schemas** (Schemathesis), ICSE 2022, [arXiv 2112.10328](https://arxiv.org/abs/2112.10328). Makes requests from the OpenAPI document. 755 bugs in 14 of 16 services.

**Runtime and network**

- **P7. Unlocking Python's Cores**, 2026, [arXiv 2603.04782](https://arxiv.org/abs/2603.04782). Python 3.14.2 without the GIL: up to 4 times faster on separate data, but 13 to 43% more energy for code that runs in one thread, and more memory. Our view: wait. Our handlers mostly wait for the database.
- **P8. QUIC is not Quick Enough over Fast Internet**, WWW 2024, [arXiv 2310.09423](https://arxiv.org/abs/2310.09423). On fast networks HTTP/3 moved up to 45.2% less data than HTTP/2, because the receiver has more work for each packet. Our view: small JSON answers are a different case, but big downloads are not. HTTP/1.1 and HTTP/2 must stay good in our server, not only HTTP/3.

**AI cost**

- **P9. Semantic Caching for Low-Cost LLM Serving**, 2025, [arXiv 2508.07675](https://arxiv.org/abs/2508.07675). Reuses an answer for a similar question. Tested on made-up data only. Our view: not now. A wrong hit gives a wrong answer without an error.

## 4. APIs

The [P86 record](records/P86.md) links to the developer guides and verification for these workflows.

**✅ Step 1: a row and its children in one query**

```python
@dataclass
class TaskFull:
    id: int
    title: str
    labels: Annotated[list[Label], Through(TaskLabel.task_id, TaskLabel.label_id, by=Label.name)]
    items: Annotated[list[Item], Children(Item.task_id, by=Item.id)]
    comments: Annotated[int, Count(Comment.task_id)]

full = await self.db.load(TaskFull, id)      # one database statement
```

The class of the answer declares the relations to load. PostgreSQL sends
binary records that Rust reads. SQLite, MySQL, MongoDB and Neo4j also load
the parent and relations in one statement. See [the guide](../dev/data.md).

**✅ Step 2: see and limit queries**

```python
@app_test
class TestOrders:
    api: TestApp

    async def test_list_stays_flat(self):
        async with self.api.queries(at_most=3):
            await self.api.request("GET", "/orders?limit=50")
```

`vector dev --sql` prints redacted statement shapes. If a test exceeds its
budget, the assertion groups the sampled shapes by count. The same
two-query budget passes with `Repo.linked` on all five databases.

**✅ Step 3: a rate for each caller**

```python
@query(allow="orders:read", rate=Rate(100, per="minute"))
async def recent(self, caller: Caller) -> list[Order]: ...
```

The limit answers 429 with `Retry-After`. It uses the caller or the socket
peer address on a public route. Two Linux workers share the allowance and
return exactly 100 successful responses in the 200-request test.

**✅ Step 4: migrate from FastAPI**

The [migration guide](../dev/from-fastapi.md) uses the Shop example to show
typed dependencies, handwritten partial updates and a multipart request.

**✅ Step 5: rules for tools**

```python
@agent_route(tools=["mail.send", "files.read"], rules=[
    Only("mail.send", to=r".+@example\.com"),
])
async def support(self, ask: Ask) -> Answer: ...
```

Remote calls use the approved description hash. A change stops the tool
until the new pin is reviewed. Argument exceptions use human approval.

**✅ Step 6: tests from the document**

`vector test --fuzz --seed 7` derives a bounded sequence of inputs from the
app's OpenAPI document, using disposable PostgreSQL. It checks for server
errors, undocumented statuses and responses outside their declared schema.

**✅ Step 7: RFC 9457**

`[server] errors = "problem"` answers `application/problem+json` with `type`, `title`, `status` and `detail`. The present form stays the default.

**✅ Step 8: adapt route concurrency to latency**

Set `adaptive=AdaptiveLimit(minimum=4, maximum=32, target_ms=80)` on a
supported route to adjust its concurrency cap within those bounds. See
[Route admission](../dev/routing-and-web.md#route-admission).

## 5. What our own comparison found

The todo servers of Test 4 (Vector2API, Go, FastAPI) do the same work. The comparison showed four things that 3,400 tests did not.

1. ✅ **Fixed in P85.** The first answer on a new HTTPS connection waited
   about 42 ms in the original comparison (Go: 0.07 ms). The TCP listener now
   sets `TCP_NODELAY`. See the [P85 record](records/P85.md).
2. ✅ **Fixed in P85.** Multiple workers now serve HTTP/1.1 and HTTP/2.
3. ✅ **Fixed in P86.** Loading a task with its labels, items, blockers and
   comment count previously took about six queries. The typed loader uses
   one statement, and the updated Vector2API app passed all 142 shared
   Test 4 checks. See the [P86 record](records/P86.md).
4. ✅ **Fixed in P89.** The TLS handshake took about 2 ms longer than in Go
   or Uvicorn. The server had no post-quantum key exchange, so it asked every
   current client for a second, slower key. It now takes 0.6 to 0.7 ms instead of 2.8.
   See the [P89 record](records/P89.md).

Our view: tests ask "is the answer right". Nobody asked "how long does it take next to the others".

## 6. Not now

- **A cache for similar questions to a model**: see P9.
- **Python without the GIL as the default**: see P7.
- **Our own engine for durable work across many machines**: a big project, and PostgreSQL jobs cover most needs.
- **`.env` files, a user interface, server-side HTML**: against earlier decisions of this project.

## 7. Limits of this research

- Votes from Stack Overflow are mostly old: a question of 2020 had six years to collect views. They show what beginners meet, not what is new.
- Reddit and the JetBrains survey refused automatic reading and are not used.
- Nobody was interviewed. Five talks with people who run FastAPI at work would teach more than this page.
