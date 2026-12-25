# 13 Our own Python compiler?

**Status: WIP draft, 25 December 2026.** Places marked TODO wait for a measurement.

## The short answer

- **No, not a compiler for Python code.** The code that you write in a handler is only 1 to 10% of the work of a request. If it took no time at all, a request would be at most about 10% faster.
- We tried the ready compilers (mypyc, Cython). They made normal handlers **no faster**.
- **Yes to more routes without Python.** In a prototype, a list with a small change gave 2.6 times the requests, and one row with a check 1.5 times. The gain comes from skipping the event loop, the framework code and the thread change, not from faster Python.
- So: let developers declare more (checks, computed fields), and let the Rust engine run it.

## Words

- **Handler body**: the lines that you write inside the method of a route.
- **Compiler**: turns code into a faster form before it runs. **JIT**: does this while the program runs.
- **Plan**: a small list of steps, as data, that our Rust engine runs.

## Where the time goes

CPU time of the server for one request, 32 clients, 1 CPU, Python 3.15.3, HTTP/1.1 over TLS. Median of 3 rounds:

| Request | All, µs | Python thread, µs | Body, with everything free as the comparison |
| --- | --- | --- | --- |
| Price of an order with 10 lines, no database | 41.9 | 18.0 | 2% (7% when the body is timed alone) |
| One row, two checks | 62.3 | 24.7 | 0 to 3% |
| List of 20 rows, each changed | 112.6 | 63.0 | 7 to 8% |
| Agent: 3 model calls and 2 tools | TODO | TODO | TODO |

"Body" is the difference to a twin route: the same request and the same database call, but a ready answer. A profile agrees: 9%, 1% and 4% in the body itself, 20 to 24% in the Python code of the framework, 11 to 17% in the event loop.

## What we measured

Requests per second, 3 rounds in turns, [lowest to highest]:

| Handler | CPython 3.15 | mypyc | Cython | JIT on |
| --- | --- | --- | --- | --- |
| Price | 23,795 [23,029-24,138] | 23,848 [23,595-24,122] | 24,391 [23,696-25,741] | 21,976 [20,504-22,103] |
| One row | 16,055 [16,027-16,648] | 16,352 [16,122-16,556] | 16,120 [14,928-16,450] | 16,695 [16,618-17,213] |
| List | 8,879 [8,474-9,012] | 8,677 [8,334-9,020] | 8,308 [8,275-8,505] | 8,915 [8,483-9,137] |

The ranges overlap nearly everywhere, so there is no gain. The JIT is slower for the price handler.

A loop with only whole numbers is different: 43.7 µs in CPython and 1.8 µs with mypyc. Handlers rarely have such loops. `@on(cpu)` functions can.

Option B, the same rows and the same answers, one build:

| Route | Python handler | Plan in Rust | Gain | Declared route, no checks |
| --- | --- | --- | --- | --- |
| One row, two checks | 16,164 [15,569-16,576] | 23,951 [23,670-24,363] | 1.48x | 23,866 |
| List of 20, each changed | 8,687 [8,673-9,017] | 22,302 [21,769-22,554] | 2.57x | 25,211 |

The gate, written before the first run, was 1.5x. The list passes. One row just misses it.

## TODO before it is final

Agent row, answers of the plan against CPython, table of the options (gain, cost, risk, what breaks), what exists (with links), how many real handlers fit (5 of 26 straight code, 9 with loops, 21 with `while` and `try`), recommendation, first step with its go or no-go test, what not to build, how it was measured.
