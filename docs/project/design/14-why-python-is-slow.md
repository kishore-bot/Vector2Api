# 14 Why is Python slow?

**Status: research, 25 December 2026. Nothing here is built into the product.** The test code was thrown away. Read [13](13-python-compiler.md) first for the compiler question.

## The short answer

- **Much of it is how we use Python, not Python itself.** The Python code of our framework takes about half of the Python thread for one row and for a list of 20, and 73% for statistics. The largest single part of the list and of statistics is that we write the same SQL text again for every request: 24% and 38%. The handler code of the developer is 3 to 13%.
- **Statistics is slow because it sends 10 statements.** The Go server sends 2. With 2 statements, the same Python route was 5.4 times as fast (with SQL written by hand, as in Go). In the todo app Go is 4.5 times as fast as we are, so the statements probably explain most of that gap.
- **The best small fix is to keep the SQL text of each kind of query.** The list got 1.22 times the requests and statistics 1.31 times, in Python only. On top of the unfinished branch `speed-binary` it is still 1.11 and 1.18 times.
- **What is not the cause here:** the garbage collector (no run seen with up to 21 rows), the lock of Python (GIL, under 1%) and the event loop (3 to 12% for uvloop).
- **What stays as long as a route runs in Python:** about 7 µs for a request that does nothing, about 8 µs for each statement and about 0.5 µs for each row that becomes an object. This includes our wrapper, Rust code and thread changes, which we may still make a little cheaper. Only a route without Python avoids it.

## Words

- **Python thread**: the one thread that runs handlers. The network and the database have their own threads in Rust.
- **µs**: a millionth of a second of CPU time.
- **Task**, **future**: objects of asyncio. A task runs a handler, a future is an answer that will come later.
- **GIL**: the lock that lets only one thread run Python code.
- **Garbage collector**: finds objects that point at each other. All other objects are freed at once, by counting references.

## Where the time of the Python thread goes

CPU time for one request, 1 CPU, 32 clients, HTTP/1.1 over TLS, Python 3.15.3, commit `fab75cb`. The Python thread is about 40% of all CPU time of the server for one row, 56% for the list and 51% for statistics.

| Part | One row | List of 20 | Statistics |
| --- | --- | --- | --- |
| **Our framework, in Python** | | | |
| Write the SQL text (`Select._changed`, `where`, `Compare`, `rows_sql`, `count_sql`) | 0.5 (2%) | 15.6 (24%) | 110.2 (38%) |
| `__init__` of dataclasses (list: the answer rows of the handler; statistics: mostly our query objects) | 0.0 | 2.4 (4%) | 17.7 (6%) |
| Database calls (`Db._run`, `_read`, `get`, `all`, `count`) | 2.8 (12%) | 4.6 (7%) | 38.1 (13%) |
| Remember rows and join reads (`_State.find`, `remember`, `_Load`) | 4.7 (19%) | 5.8 (9%) | 7.8 (3%) |
| Counters for each statement (`Monitor.record`, tracing) | 1.3 (5%) | 1.4 (2%) | 20.7 (7%) |
| Tenant check, facts about the model | 0.8 (3%) | 1.3 (2%) | 11.7 (4%) |
| Wrapper around each handler | 1.3 (5%) | 2.2 (3%) | 2.9 (1%) |
| **asyncio and uvloop** | | | |
| Tasks and futures (C and Python code of asyncio) | 3.2 (13%) | 1.4 (2%) | 10.8 (4%) |
| Event loop (uvloop): callbacks | 3.0 (12%) | 1.7 (3%) | 13.8 (5%) |
| **Between Rust, Python and threads** | | | |
| Start and end a request (Rust) | 1.5 (6%) | 2.1 (3%) | 2.8 (1%) |
| Send a statement (Rust) | 1.0 (4%) | 1.4 (2%) | 13.2 (5%) |
| Linux: wait, change threads, signal another thread | 1.6 (7%) | 3.3 (5%) | 19.1 (7%) |
| GIL: take and release | 0.1 (1%) | 0.1 (0%) | 0.6 (0%) |
| **Data** | | | |
| Rows to Python objects (Rust) | 1.2 (5%) | 9.7 (15%) | 5.5 (2%) |
| Free those objects | 0.2 (1%) | 2.6 (4%) | 1.4 (0%) |
| Answer to JSON (Rust) | 0.3 (1%) | 3.3 (5%) | 1.3 (0%) |
| **The handler body** (list: with its dataclasses above 8.2, 13%) | 0.6 (3%) | 5.8 (9%) | 10.0 (3%) |
| **Garbage collector** | none seen | none seen | none seen |
| **Sum** (rounding, and 0.7 of other code in statistics) | 24.4 | 64.8 | 288 |

The same time, sorted by what the CPU does (one row / list / statistics): the interpreter itself 30 / 31 / 40%, the C code of Python such as attribute and dictionary lookups 27 / 30 / 31%, making and freeing objects 16 / 17 / 13%, Rust 13 / 15 / 7%, Linux 7 / 5 / 7%, uvloop 6 / 2 / 2%.

**Not separated:** counting references is mixed into the code of the interpreter, so it hides in several rows. Small steps of 1 to 2 µs can be in the wrong row.

### A second way to measure

Small test routes that each add one layer. µs on the Python thread, middle value of 3 rounds:

| Step | One row | List | Ten counts |
| --- | --- | --- | --- |
| Answer that is ready, no database | 7.8 | 11.8 | not measured |
| + fixed SQL, sent straight to Rust, and one future for each statement | 11.1 | 24.3 | 82 |
| + `Db._run` (counters, checks) | 13.3 | 27.9 | 106 |
| + the normal call (`get` without joined reads, `all`, `count`) | 17.5 | 56.7 | 297 |
| + joined reads of `get` | 24.5 | | |
| + the handler body | 24.4 | 64.8 | |

Both ways agree: the largest step of the list and of the counts is between `_run` and the normal call. That is SQL text, and for the list also remembering the rows. One more `count` costs 30 µs: 8 for the trip, 2 to 3 for the counters, 19 to build the query.

## Python, or us?

| Part | Whose cost | What Go does for the same step |
| --- | --- | --- |
| SQL text | **Ours.** Each step such as `.where()` copies 14 fields of the query, then the text is joined again | The text is a constant in the program |
| 10 statements for statistics | **Ours**, the app and the missing feature | 2 statements, one with `count(*) FILTER` |
| Joined reads for one `get` | **Ours.** A second task and a shield, so that parallel reads become one statement | Nothing: the Go app does not join reads |
| Remember rows, counters | **Ours** | Not in the Go app |
| Tasks, futures, event loop | **Mostly Python.** asyncio [plans the callback of a future for later](https://docs.python.org/3.15/library/asyncio-future.html), it does not run it at once | A goroutine waits. [Its cost is little more than a stack of a few kilobytes](https://go.dev/doc/faq#goroutines). Start one and wait for it: 0.3 µs, a second task in asyncio: 2.3 |
| Rows to objects | **Both.** An object with its own dictionary for each row | A struct with fixed places. The compiler [puts values on the stack when it can](https://go.dev/doc/faq#stack_or_heap). 21 rows: 1.0 µs, ours 9.7 with reading the values |
| Answer to JSON | Not a problem: Rust, 3.3 µs for 20 rows | 4.8 µs with the standard library |
| Interpreter, attribute lookups | **Python** | Machine code, places of fields known before the start |
| Thread changes | **Ours**, the design with three threads. On 1 CPU a request without a database caused about one change on each side | The scheduler of Go changes goroutines inside the process |

## Experiments

The gates were written down before the first round. Requests per second, 3 rounds in turns, middle value and [lowest to highest]. All variants gave the same answers, but of each answer we compared only the first 300 characters.

| Change | One row | List | Statistics | Result |
| --- | --- | --- | --- | --- |
| Today | 15,515 [13,305-16,388] | 8,209 [7,511-8,622] | 1,758 [1,681-1,794] | |
| **Keep the SQL text** of each kind of query (gate: list 1.05x, statistics 1.10x) | 15,853 [15,126-16,187] | **10,013 [9,605-10,285]** | **2,303 [2,129-2,354]** | **Passed: 1.22x and 1.31x** |
| A query object that is cheaper to copy (no gate of its own) | 15,825 [13,709-16,251] | 8,922 [8,878-8,964] | 2,050 [1,938-2,059] | 1.09x and 1.17x. Solves the same problem less well |
| `get` in the main task goes straight to the database (gate: 1.10x) | 16,699 [16,007-16,817] | 8,215 [8,133-8,479] | 1,716 [1,662-1,781] | **Missed.** Python thread 25.7 to 18.8 µs, but the database thread rose from 22.4 to 26.2 |
| Keep the fingerprint of each SQL text for the counters (gate: 1.05x) | 15,796 [15,367-16,340] | 8,698 [7,623-8,760] | 1,790 [1,659-1,890] | **Missed**, inside the spread |
| An answer wakes the handler at once, not through the loop (gate: 1.05x and 1.10x) | 15,642 [15,217-16,353] | 8,695 [8,668-8,887] | 1,701 [1,696-1,717] | **Missed** |
| The same, and the end of a request without a callback | 14,666 [14,282-16,056] | 7,307 [6,786-7,574] | 1,611 [1,293-1,634] | **Missed, slower** for list and statistics. We do not know why |
| Rows made without the detour over `__new__` and `__dict__` (gate: 1.05x) | 16,094 [16,051-16,862] | 8,609 [8,283-8,794] | 1,735 [1,712-1,748] | **Missed**, inside the spread |
| Garbage collector off (only a ceiling) | 15,747 [15,122-16,634] | 8,248 [7,222-8,696] | 1,759 [1,562-1,816] | No gain, so it is not a cause |

**Fewer statements and fewer trips, and the same on the branch of `speed-binary`** (`c9e718d`, unfinished; its numbers here are ours). That commit still had a scheduling policy that is not in the final version, so its rows below are too high for the code of today. A second run, 3 rounds in turns:

| | Python thread, statistics | One row | List | Statistics |
| --- | --- | --- | --- | --- |
| Today | 279 µs | 16,577 [16,360-16,889] | 8,801 [8,717-8,948] | 1,824 [1,789-1,850] |
| Ten counts at the same time with `asyncio.gather` | 257 µs | | | 2,067 [1,973-2,070] |
| The same 9 counts in one trip to Rust and back, SQL written by hand (gate: 1.5x) | 69 µs | | | 3,775 [3,690-3,840], 2.07x, but see below |
| 2 statements, one with all counts, SQL written by hand | 39 µs | | | **9,789 [9,741-10,037], 5.4x** |
| `speed-binary` | 239 µs | 18,413 [16,112-18,696] | 10,993 [10,529-11,181] | 2,299 [2,211-2,307] |
| `speed-binary` and the kept SQL text | 176 µs | 17,872 [16,366-17,955] | **12,237 [12,149-12,397]** | **2,703 [2,659-2,767]** |
| The same, with the cheaper query object and the straight `get` | 167 µs | 18,293 [17,475-18,307] | 12,883 [12,179-13,047] | 2,528 [2,450-2,542], slower |

**The 2.07x is mostly not the one trip.** That route also skips the building of the SQL. Ten trips with fixed SQL gave 3,028 [2,981-3,054] in the first test, so one trip alone is only about 1.25x, and 2 statements about 3.2x (another run, so not exact).

The straight `get` gained nothing for one row there either, so we drop it. All four statistics routes gave the same answer for all 40 projects, and five joined reads were still one statement.

**Counters of the processor**, Python thread, one request: 12,700 instructions for an empty handler, 136,000 for one row, 499,000 for the list, 1,668,000 for statistics. With fixed SQL sent straight to Rust one row needs 40,000. The thread changes 5.6 times for statistics and 0.4 times with `speed-binary`.

**Already tried before, not repeated:** settings of the garbage collector ([P71](../records/P71.md): at most 0.5% less CPU), running handlers without a task ([P04](../records/P04.md): 0.2 µs, and it breaks `asyncio.timeout`; handlers already start at once and only touch the loop when they wait), Python without the GIL ([P11](../records/P11.md): slower on one thread), compilers and the JIT ([13](13-python-compiler.md)).

**Python without the GIL would not help here.** The network and database threads never take the GIL. The Python guide says that such a build has [1 to 8% more cost on average](https://docs.python.org/3.15/howto/free-threading-python.html), 8% on Linux with an Intel type of CPU.

## What to do, best first

Do not add the gains together: they overlap.

| | What | Expected | Size (estimate) | Risk |
| --- | --- | --- | --- | --- |
| **1** | Several counts in one statement (branch `speed-go` has code for it, we did not test that code) | Statistics: 5.4x in our test route, with SQL written by hand | Exists on that branch | Low: a new call, old code stays the same |
| **2** | Keep the SQL text of each kind of query | List 1.22x, statistics 1.31x; after 3: 1.11x and 1.18x | 100 to 250 lines with tests | Medium: the key must hold everything that changes the text: tenant, soft delete, `None`, order, locks. A wrong key gives wrong SQL. When unsure, build the text as today. The store needs a limit |
| **3** | Finish branch `speed-binary`: one signal for requests that arrive together, other threads wake up without interrupting Python, rows remembered only when asked | **Out of date:** 1.25x and 1.26x here came mostly from a scheduling policy that was removed later, because it was up to 17 times slower next to a busy program. The final branch gives the list 1.06x and statistics nothing ([P91](../records/P91.md)) | Done | See P91 |
| **4** | More declared routes, which run without Python | List 2.57x, one row 1.48x ([13](13-python-compiler.md)) | Small steps | Low |
| **5** | One trip for several different statements that do not depend on each other | About 1.25x for 9 counts when the SQL text is kept already | 200 to 400 lines | Medium: a new call, errors and transactions need rules. Only when real apps need it |

**The ceiling of all work inside Python**, from the test routes with fixed SQL: 1.17x for one row, and by our calculation about 1.6x for the list. For more, Python must not run.

## What not to do

- Do not change the garbage collector, and do not turn it off. With 100 rows for each request it does run, about 7 µs a request in [P71](../records/P71.md), but higher limits saved no CPU there either.
- Do not go around asyncio (own futures, own end of a request) and do not add the straight `get`. They gave nothing.
- Do not wait for a faster Python or a Python without the GIL. A handler that waits for a database gains little from both.
- Do not tell developers to write "faster" handlers. Their code is 3 to 13% here. One statement less saves far more: about 30 µs on the Python thread and 25 on the database thread.

## What cannot be fixed in Python

- Each value is an object with a type and a counter, and each step looks up what to do. A compiler does not help much, see 13.
- One Python thread at a time for each process. More CPUs need more processes, as today.
- Every database call must go out of Python and back: about 8 µs for each statement on the Python thread, a part of it in our Rust code and in Linux.
- Each row that Python code reads must become an object: about 0.5 µs a row with 6 fields.

## How it was measured

One laptop in WSL2. Server on 1 CPU, PostgreSQL 18.7 on 4, load client on 4. 2,000 items, 40 projects, 2,000 tasks. Release build with symbols, no PGO, pulse off, uvloop 0.24.0. The statistics route is a copy of the one in the todo app. 3 seconds for each cell after 1 second of warm-up; the list of experiments is one build with switches. Other work on the laptop disturbed some rounds, which is why some ranges are wide.

- Profile: Linux `perf`, 5,000 samples a second, 16,500 to 19,200 samples for each of the three routes. It made the Python thread 11 to 15% slower. A second profile with the names of the Python functions (`-X perf`) made it 30 to 42% slower, so we used it only to divide the part "our Python code" by function.
- For a request without a database, `perf` itself made the thread 75% slower, so we show no shares for it.
- The first try of three test routes had a wrong table name and gave errors. It was thrown away. No errors in any number shown. The tables come from different runs, so compare only inside one table.
- **Not measured:** more than one CPU, HTTP/2 and HTTP/3, writes and transactions, real todo app with these changes, how much time Go needs for each step in a real request (that column comes from its source, the linked pages and a very small test).
