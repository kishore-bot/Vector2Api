# 13 Our own Python compiler?

**Status: research, 25 December 2026. Nothing here is built into the product.** The prototype was thrown away.

## The short answer

- **No. We should not build a compiler for Python code.** The code that you write in a handler is a small part of the work of a request: at most about 10% in three normal handlers, 17 to 29% in an agent handler.
- We tried the ready compilers mypyc and Cython, and the JIT of Python 3.15. None made our handlers clearly faster.
- **Widen the routes that need no Python instead.** A list of 20 rows with a small change gave **2.57 times** the requests when Rust ran it. The gain comes from skipping the event loop, the framework code in Python and the change of threads. It does not come from faster Python.
- For one row with two checks the gain was **1.48 times. That missed our gate of 1.5**, which we wrote down before the first run.
- First step: let a view count rows with a condition, so that the statistics route of the todo app needs one or two statements instead of 10. After that, the same route without Python.

## Words

- **Handler body**: the lines that you write inside the method of a route.
- **Compiler**: turns code into a faster form before it runs. A **JIT** does this while the program runs.
- **Declared route**: a route like `query(Order).get()`. Rust answers it, Python does not run.
- **Plan**: a short list of steps, kept as data, that our Rust engine runs.
- **Fallback**: when the fast way cannot give the right answer, normal Python (CPython) runs the handler.

## Where the time of a request goes

CPU time of the server for one request. 1 CPU, 32 clients (agent: 40), Python 3.15.3, HTTP/1.1 over TLS, middle value of 3 rounds:

| Request | All | Python thread | Of it: the handler body |
| --- | --- | --- | --- |
| Price of an order with 10 lines, no database | 41.9 µs | 18.0 µs | 7% of all when timed alone, 9% in the profile (the twin says 2%, see below) |
| One row with two checks | 62.3 µs | 24.7 µs | 0 to 3% |
| List of 20 rows, each one changed | 112.6 µs | 63.0 µs | 7 to 8% |
| Agent: 3 model calls, 2 tools, JSON | 46.8 µs | 29.8 µs | 18 to 29% (17% when timed alone) |

How we know: each handler has a twin that does the same database or model calls, but returns a ready answer. The difference is the body. The twin of the price handler is not clean: it cost the network thread about 5 µs more, for a reason that we do not know, so trust the other two numbers there. A profile gives the same picture for the first three: the body itself has 9%, 1% and 4%, the Python code of our framework 20 to 24%, and the event loop 11 to 17%.

What this means:

- If a compiler made the body of the list take **no time at all**, the list would be 1.12 times as fast. That is the ceiling of every compiler for handlers.
- For the agent the ceiling is about 1.2 to 1.4 in CPU time. But the model waits there were only 2 ms. A real model needs far longer, so a user sees no difference.

## What the compilers gave

Requests per second, 3 rounds in turns, middle value and [lowest to highest]:

| Handler | CPython 3.15 | mypyc 2.5.0 | Cython 3.3.2 | JIT on |
| --- | --- | --- | --- | --- |
| Price | 23,795 [23,029-24,138] | 23,848 [23,595-24,122] | 24,391 [23,696-25,741] | 21,976 [20,504-22,103] |
| One row | 16,055 [16,027-16,648] | 16,352 [16,122-16,556] | 16,120 [14,928-16,450] | 16,695 [16,618-17,213] |
| List | 8,879 [8,474-9,012] | 8,677 [8,334-9,020] | 8,308 [8,275-8,505] | 8,915 [8,483-9,137] |
| Agent, µs of CPU for one request (less is better) | 46.8 [46.1-64.8] | 49.0 [47.9-52.4] | 50.0 [46.0-56.1] | 46.0 [43.7-75.1] |

The agent mostly waits for the model and does not fill the CPU, so there we compare CPU time and not requests.

No compiler shows a clear gain: nearly all ranges overlap. The price handler had fewer requests with the JIT. The cause is not known, because its body alone was faster.

The body alone, without a server, in µs for one call:

| Body | CPython | mypyc | Cython | JIT | CinderX |
| --- | --- | --- | --- | --- | --- |
| Price | 3.08 | 3.57 | 3.89 | 2.68 | 2.65 |
| One row | 0.60 | 0.77 | 0.73 | 0.58 | 0.61 |
| List | 10.91 | 11.67 | 11.86 | 11.06 | 10.30 |
| Agent | 7.97 | 8.48 | 8.36 | 7.95 | 8.40 |
| **A loop with whole numbers, 360 steps** | 42.37 | **1.76** | 25.89 | not stable | not measured |

- A handler makes objects, reads fields, joins texts and calls JSON code. CPython already does that in C, so a compiler has nothing left to win.
- A loop with numbers is different: 24 times faster with mypyc. That belongs in `@on(cpu)` functions, not in handlers. A developer can compile such a file with mypyc today, without help from us.
- CinderX ran in its automatic mode. We did not check which functions it compiled.

## What Rust without Python gave (option B)

A small translator (52 lines) read the source of two handlers and made a plan. The engine (119 new lines of Rust, plus the wiring) ran it. The same rows, one build, 3 rounds in turns:

| Route | Python handler | Plan in Rust | Gain | Declared route that exists today, no checks or changes |
| --- | --- | --- | --- | --- |
| List of 20, each one changed | 8,687 [8,673-9,017] | 22,302 [21,769-22,554] | **2.57x** | 25,211 [25,186-26,451] |
| One row, two checks | 16,164 [15,569-16,576] | 23,951 [23,670-24,363] | **1.48x, missed the gate** | 23,866 [23,730-24,586] |

- A plan costs almost nothing more than the declared routes that we already have. For one row even the plain declared route is only 1.48 times as fast, so no plan can do better there: the network and the database take the rest.
- **Right answers:** on normal data all 2,014 compared answers were the same as from CPython, with the 400, 404 and 409 errors.
- **Wrong answers:** the prototype answers **500** for a result over 64 bits (Python has no limit for whole numbers) and for text that is not ASCII, such as `Straße`. A product would need a fallback to CPython that gives the same answer. The prototype has none, so it cannot be used as it is.

**How much real code fits?** We checked the 26 Python handlers of the todo app and `examples/shop` with a script. 10 more routes there are declared already.

| Allowed in the subset | Handlers that fit |
| --- | --- |
| Straight code: read, check, change, return | 5 of 26 |
| Also `for` loops and list building | 9 of 26 (35%, our gate was 25%) |
| Also `while` and `try` | 21 of 26 |

How we counted: the first, stricter script found only 4 of 30 (13%), below the gate. We then allowed calls that a plan could know, such as `client_key()`, `datetime.now()` and `View.of(row)`, and left out `examples/orders.py`, whose 4 handlers keep their data in memory and do not fit. With that file it is 9 of 30 (30%).

Two more warnings. Only 5 of the 26 are reads, and only 2 of the 9 that fit. The prototype has no writes, so their gain is **not measured**. And two apps by the same authors are a small sample.

## The options

| | Option | Gain | Cost | Risk | What breaks |
| --- | --- | --- | --- | --- | --- |
| **A** | Declare more: counts with a condition, checks, computed fields | 2.57x (list), 1.48x (one row), measured with the plan engine that A would use too | Small steps, each useful alone | Low: the developer sees what is declared, startup refuses the rest | Nothing that exists |
| **B** | Translate simple handlers by ourselves, CPython for the rest | The same as A | High: every Python rule must be copied and tested, for ever | High: a silent difference is a wrong answer. A fallback after a write needs a rollback first | Big numbers, Unicode, order and text of errors, breakpoints, middleware, tracing, tests that replace methods |
| **C** | mypyc or Cython in `vector build` | None measured for handlers. 24x for number loops | Medium: a C compiler, one build for each system | Medium | A whole `@unit` class does not start: mypyc fails at our decorator, Cython at the startup check. Only separate functions worked. No `pdb` and no profiling inside mypyc code |
| **C2** | The same for the Python code of our own framework | Not measured. That code has 20 to 24% of the CPU, so at most about 1.3x if it cost nothing. Expect much less: compiled handlers were not faster | Medium | Medium | Users change nothing, but our own debugging and tracing get harder |
| **D** | Make machine code ourselves (Cranelift, frame hook) | Not built. At most the ceiling above: 1.12x for the list | Very high | Very high: private functions of CPython that change each year | An empty hook alone made the bodies 8 to 25% slower and the list route 11% |
| **E** | Our own Python | None shown | Years, for a team | Extreme | C extensions, packages, debuggers |

- C and D had to have a body of at least 15% in two of three handlers, and at least 10% more requests. Only the agent reached the first point, none reached the second: **no go**.
- B passes for the list and for the number of handlers, and fails for one row and for equal answers on special values: **no go as it is**.
- An older trial points the same way: Monty, a small Python written in Rust, was 11 to 16% slower than CPython in plain handlers ([P66](../records/P66.md)).

## What exists

"Checked" means that we read the linked page ourselves. "Ran" means that we also ran it here on Python 3.15.3.

| Tool | State and licence | Python 3.15 | What matters for us | |
| --- | --- | --- | --- | --- |
| [CPython JIT](https://docs.python.org/3.15/whatsnew/3.15.html) | Experimental | Yes | 7-8% faster on average, single tests from 15% slower to over 100% faster | Ran |
| [Tail-call interpreter](https://docs.python.org/3.15/whatsnew/3.15.html) | Part of CPython | Yes | Our test Python has it already, so all numbers here include it | Ran |
| [mypyc](https://mypyc.readthedocs.io/en/latest/differences_from_python.html) | MIT | Yes | No breakpoints, no profiling hooks, no free replacing of functions | Ran |
| [Cython](https://cython.readthedocs.io/en/latest/src/userguide/limitations.html) | Apache-2.0 | Yes, since [3.3](https://raw.githubusercontent.com/cython/cython/master/CHANGES.rst) | `inspect` does not see its functions as functions | Ran |
| [CinderX](https://github.com/facebookincubator/cinderx) (Meta) | MIT, experimental outside Meta | Yes | JIT for normal CPython. Its Static Python gave Meta [3.7% more requests](https://arxiv.org/abs/2206.13831) in 2022 | Ran |
| [Frame hook, PEP 523](https://docs.python.org/3.15/c-api/subinterpreters.html) | Private functions of CPython | Yes, changed in 3.15 | The base for option D | Ran |
| [Nuitka](https://nuitka.net/changelog/Changelog.html) | AGPL with an exception (licence not checked by us) | Yes, since 4.4 | Mostly for packing programs. We found no number for web servers | Checked |
| [Numba](https://numba.readthedocs.io/en/stable/reference/pysupported.html) | BSD | Yes (from a sub agent) | No `async def`, no normal classes | Checked |
| [Codon](https://docs.exaloop.io/language/overview/) | Apache-2.0 (from a sub agent) | Not said | Whole numbers have 64 bits, classes cannot change at run time | Checked |
| [Pyston](https://github.com/pyston/pyston) | Archived in November 2026 | No | Said "roughly 30%" for web servers. The project ended | Checked |
| [GraalPy](https://github.com/oracle/graalpython) | UPL (from a sub agent) | No, 3.13 | C extensions are experimental | Checked |
| [PyPy](https://pypy.org/) | Not checked | No, 3.12 | "3.2 times faster" on its own tests. C extensions go through an extra layer | Checked |
| [Mojo](https://mojolang.org/releases/) | Apache-2.0 with exceptions (from a sub agent) | Not said | Another language, not a compiler for our users' code | Checked |
| [RustPython](https://github.com/RustPython/RustPython) | MIT | Aims at 3.15 | "Not totally production-ready" | Checked |

We found no web framework that publishes requests per second for compiled handlers. That search was short.

## Recommendation

1. **Do option A, in small steps.** It is the small compiler that we already have: typed declarations become a Rust plan at startup.
2. **Do not start option B now.** Look at it again when A has the engine for checks and computed fields, and real apps still have many simple handlers in Python. It then needs the fallback and equal answers in every test.
3. **Later, a cheap helper:** `vector check` can say "this handler can be a declared route". The script of this research did nearly that. A wrong hint costs nothing, a wrong translation gives a wrong answer.
4. **Tell developers** in the docs: number loops go into `@on(cpu)`, and mypyc can compile that file.

### The first step

**Counts with a condition in a view**, such as `done: Annotated[int, Count(Task.project_id, where=Task.status == "done")]`. `Count` exists already, but has no `where`.

Why this one: statistics is the read where we are furthest behind Go, 1,540 against 6,959 requests a second. It sends 10 statements, and the Python thread uses about 64% of the CPU.

| | What | Size (estimate) | Go, else remove it and write that down |
| --- | --- | --- | --- |
| **0** | Before we build anything: one statement written by hand, with typed `db.sql`, in a copy of the todo app | 20 lines, thrown away | At least 1.5 times the requests at 32 clients, 3 rounds in turns, ranges apart |
| **1a** | `Count(..., where=...)`, used with `db.load` in the same Python handler. Python still builds the list `priorities` and gives the date `today` | 200 to 400 lines with tests, because all five databases need it | The same gate, and the same answers as today for: no tasks, another tenant, deleted rows, a missing project |
| **1b** | The same route declared, with no Python | Not known yet. A view has no query parameter (`today`) and no list of counts (`priorities`) today | At least 1.5 times the requests of 1a, the same answers, no other declared route slower |

The gain of these steps is **not measured yet**. A similar change, one task with its parts, went from 2,068 to 26,240 ([P87](../records/P87.md)). There, too, many statements became one, so that is no promise for this route.

**The second step** is checks and computed fields on `.page()` and `.get()`. A list has the measured 2.57x, but few handlers of the two apps need it today. The gate is the same 1.5x for a list. One row is no reason to build it. Numbers over 64 bits and all Unicode text must give the same answer as CPython, or the request goes to CPython.

## What we should not build

- Our own Python, or our own machine code from Python byte code.
- A frame hook inside CPython. The empty one already costs time.
- mypyc or Cython as a part of `vector build`. It adds a C compiler and strange errors for no gain.
- A translation that the developer does not see and that has no fallback.

## How it was measured

One laptop in WSL2. Server on 1 CPU, PostgreSQL 18.7 on 4, load client on 4. Release build with symbols, without PGO, pulse off, uvloop. 3 seconds for each cell after 1 second of warm-up. The compiler tables use the build of commit `63434e7`, the plan table a patched build of `fab75cb`, so compare only inside one table. No other build ran during the rounds that count; one round was thrown away because of that. No errors in any cell that is shown. The agent had 40 clients, because more ran into the request limit. The numbers compare variants on this computer and are no public claim.
