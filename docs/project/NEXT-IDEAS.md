# Next ideas: what developers need, and what research says

Written on 24 December 2026. Step 1 is built since then ([P87](records/P87.md)); nothing else in part 4 is. Votes, points and views were read on that day from the GitHub, Stack Overflow and Hacker News APIs. They count people who care, not people who agree with our answer.

"Source" means that the page or paper says it. "Our view" is our own judgement.

## 1. The next steps, in order

| # | Step | Why | Size |
| --- | --- | --- | --- |
| 1 | **Built.** Load a row with its children in one query | Our ORM sent about six queries where the Go and FastAPI todo servers send one (part 5) | M |
| 2 | Show the SQL of a request, and a query limit in tests | The SQL log question for Spring has 748,000 views; hidden relation queries are the top async SQLAlchemy question | S |
| 3 | A rate limit for each caller on a route | FastAPI has none, so people add `slowapi` (2,073 stars). We have one rate for each tenant (`tenant_rate`), for the whole app only | M |
| 4 | A guide "From FastAPI", with one real project | "How to structure a FastAPI project": 90 votes, 118,000 views. The official template has 46,537 stars | S |
| 5 | Rules for tool arguments, and a fixed hash of tool descriptions | "The S in MCP stands for Security": 730 points. Papers P1 to P3 | M |
| 6 | Tests made from the OpenAPI document (`vector test --fuzz`) | P6 found 755 bugs in 14 of 16 services with this method | M |
| 7 | Error answers in the RFC 9457 form, as a setting | Asked for in FastAPI (12 votes); a web standard | S |
| 8 | A limit for each route that follows its latency | P4 and P5. Only useful for apps with much traffic | L |

A small thing for every release: a speed check of new connections in CI. It would have found the bug in part 5.

Our view on the order: 1 to 4 help every user in the first week. 5 fits what makes this project different. 8 waits until somebody has that problem.

## 2. What developers ask for

| Need | Source | We have today | Gap |
| --- | --- | --- | --- |
| Understand a refused request | [Error 422 with POST](https://stackoverflow.com/questions/59929028): 128 votes, 347,000 views | `400 E_VALIDATION` with a sentence for each field | Collect the most common mistakes in one page of the docs |
| Know why requests wait for each other | [Runs calls in serial](https://stackoverflow.com/questions/71516140): 118 votes; [background task blocks others](https://stackoverflow.com/questions/67599119): 77 votes | `@on(blocking)`, `@on(cpu)`; `vector dev` names code that holds up the event loop (`cli/watch.py`) | Say it in the guide of step 4 |
| A clear project structure | [Best practices for structure](https://stackoverflow.com/questions/64943693): 90 votes, 118,000 views | `vector new --shape`, `vector g unit`, `vector split` | Step 4 |
| One class for the API and the database | [Bridge Pydantic with SQLAlchemy](https://github.com/fastapi/fastapi/issues/214): 83 reactions; [Oxyde, an ORM with a Rust core](https://news.ycombinator.com/item?id=47364260): 155 points. One comment there: "I've wasted so many hours keeping API schemas and ORM models in sync" | `Model` is both; `Repo[T]` | None. Say it early in the README |
| Change only some fields | [Make every field optional](https://stackoverflow.com/questions/67699451): 82 votes, 177,000 views | `query(Order).update(Order.status)` makes a `PATCH` | The same for a handler that a person writes |
| Routes as classes | [Class-based views](https://github.com/fastapi/fastapi/issues/270): 71 reactions | `@unit` classes | None |
| Sessions | [First-class sessions](https://github.com/fastapi/fastapi/issues/754): 123 reactions | `[sessions]`, see "Sessions" in `docs/dev/routing-and-web.md` | None |
| The QUERY method | [QUERY and RFC 10008](https://github.com/fastapi/fastapi/discussions/15839): 34 votes, the most for a FastAPI discussion since 2025 | `@query` with a body answers QUERY | None. We are early here |
| HTTP/3 | [Granian: HTTP3](https://github.com/emmett-framework/granian/issues/550): 7 reactions | The default | None. The low number says: HTTP/3 alone does not win users |
| A file or upload next to JSON | [File and JSON body](https://stackoverflow.com/questions/65504438): 84 votes, 115,000 views | Uploads, see `docs/dev/routing-and-web.md` | Check that one route can take both, then show it |
| See the SQL | [Log SQL in Spring Boot](https://stackoverflow.com/questions/30118683): 557 votes, 748,000 views | `vector db explain` for one page | Step 2 |
| Relations without hidden queries | [Relationships with async SQLAlchemy](https://stackoverflow.com/questions/70104873): 27 votes | `Repo.linked` loads in groups | Step 2 makes a mistake visible |
| Settings from a `.env` file | [Spring issue](https://github.com/spring-projects/spring-boot/issues/24229): 75 reactions; [Nest question](https://stackoverflow.com/questions/63285055): 203,000 views | `vector.toml`, flavors and an encrypted vault | None planned. A `.env` file with keys in it is what the vault replaces |
| Work that survives a restart | Hacker News: [pg_durable](https://news.ycombinator.com/item?id=48414367) 474 points, [SQLite engine](https://news.ycombinator.com/item?id=45992316) 178, [Absurd](https://news.ycombinator.com/item?id=45797228) 169 | Jobs and sagas in PostgreSQL | One page that shows a crash and the recovery |
| Safe tools for agents | [The "S" in MCP](https://news.ycombinator.com/item?id=43600192): 730 points; [a mail server with a back door](https://news.ycombinator.com/item?id=45395957): 308 points | Approvals, audit log, sandbox, `vector guard` | Step 5 |
| Less memory, faster start | FastAPI: [memory growth](https://github.com/fastapi/fastapi/discussions/14742) 20 votes, [startup time](https://github.com/fastapi/fastapi/discussions/16110) 12 votes | Measured in Test 3 | Add start time and memory to `perf` in CI |
| A project that will not stop | FastAPI: [slow development](https://github.com/fastapi/fastapi/discussions/3970) 88 votes, the most of all discussions; [find maintainers](https://github.com/fastapi/fastapi/issues/4263) 87 reactions | One maintainer | A public plan and quick answers to issues. No code can fix this |

## 3. Papers

[P88](records/P88.md) reviews the full text of P7, P8 and P9 and links to
newer research. It records the HTTP transport measurements and the
decisions to keep process workers and defer semantic response caching.

The abstract of each paper was read, not the full text. All numbers are the authors' own, on their setup.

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

## 4. Sketches

Step 1 works. The others are proposals: that code does not work today.

**Step 1: a row and its children in one query (built)**

```python
@dataclass
class TaskFull:
    id: int
    title: str
    labels: Annotated[list[Label], Through(TaskLabel.task_id, TaskLabel.label_id, by=Label.name)]
    items: Annotated[list[Item], Children(Item.task_id, by=Item.id)]
    comments: Annotated[int, Count(Comment.task_id)]

full = await self.db.load(TaskFull, id)      # one SELECT on PostgreSQL
```

The class of the answer says what to load, so nobody writes SQL or loops. PostgreSQL sends binary records and Rust reads them, so there is no JSON work in the database. The other databases use one query for each part; one statement there is still open. See [the guide](../dev/data.md).

**Step 2: see and limit queries**

```python
@app_test
class TestOrders:
    api: TestApp

    async def test_list_stays_flat(self):
        async with self.api.queries(at_most=3):      # fails and prints each SQL text with its count
            await self.api.get("/orders?limit=50")
```

`vector dev --sql` prints the statements of each request, without values. Proof: a route with one query for each row must fail the test, and pass after it uses `Repo.linked`, on all five databases.

**Step 3: a rate for each caller**

```python
@query(allow="orders:read", rate=Rate(100, per="minute"))
async def recent(self, caller: Caller) -> list[Order]: ...
```

It answers 429 with `Retry-After`. The key is the caller, or the address on a public route. Decide first: counts in one process are cheap, but two workers then allow twice the rate. Proof: 200 calls at once give exactly 100 answers with 200, also with two workers.

**Step 5: rules for tools**

```python
@agent_route(tools=[Mail.send, Files.read], rules=[
    Only(Mail.send, to=r".+@example\.com"),      # another address waits for a person
])
async def support(self, ask: Ask) -> Answer: ...
```

The hash of each outside tool's description is stored when a person accepts it. A changed description stops the tool. Proof: the cases of P2 with and without the rules, and a set of normal tasks that must still work.

**Step 6: tests from the document**

`vector test --fuzz --seed 7` sends made-up valid and invalid requests to a fresh database. It fails on a 500, on a status that the document does not name, and on a body that does not match. The seed repeats a run. First question: use Schemathesis (3,933 stars), or our own typed plan.

**Step 7: RFC 9457**

`[server] errors = "problem"` answers `application/problem+json` with `type`, `title`, `status` and `detail`. The present form stays the default.

## 5. What our own comparison found

The todo servers of Test 4 (Vector2API, Go, FastAPI) do the same work. The comparison showed four things that 3,400 tests did not.

1. The first answer on every new HTTPS connection waited about 42 ms (Go: 0.07 ms). The server did not set `TCP_NODELAY`. It is fixed for 0.3.1. HTTP/3 never had it.
2. With HTTP/1.1 or HTTP/2 switched on, the server refused to run more than one worker. So Python code had one CPU core for those clients. Fixed for 0.3.1.
3. One task with its labels, items, blockers and comment count takes about six queries with our ORM. Go and FastAPI do it in one, written by hand. Fixed: step 1.
4. **Open.** The original TLS handshake took about 2 ms longer than in Go
   or Uvicorn. P88 separated TCP connect, TLS, and first-byte timing.
   Vector's cold HTTP/1.1 handshake was 0.123 ms slower than the local
   OpenSSL reference at the median. Repeating the original peer
   comparison remains open. See [P88](records/P88.md#cold-tls).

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
