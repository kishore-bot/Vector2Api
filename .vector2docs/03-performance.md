# 03 Performance

All numbers here are **targets or hypotheses** until a record in `records/` shows a measured run.

## Why HTTP/3 changes the old numbers

| Effect | Handling |
| --- | --- |
| QUIC always encrypts and UDP costs more CPU than TCP. One study measured up to 45% lower bulk rate than HTTP/2 on fast networks ([paper](https://arxiv.org/html/2310.09423v2)) | Batch with UDP GSO/GRO. Measure small requests ourselves |
| Old Go and Rust numbers used HTTP/1.1, no TLS | History only. New baselines in P02. Go runs HTTP/3 too |
| 0-RTT early data can be replayed | Allowed only for `query`, never `command` |

## Time budget (hypothesis, from one local measurement)

On the owner's machine (Python 3.15.2, one CPU), P04 measured the bare cost of one call: plain function 0.02 us, async handler stepped by hand 0.19 us, eager asyncio Task 0.41 us, normal asyncio Task 0.89 us. `json.dumps` costs 2.0 us. So Rust does network, routing, validation and JSON. Python runs only the method body.

| Step | Owner | Target (hypothesis) |
| --- | --- | --- |
| QUIC and HTTP/3 parse | Rust | measure in P02 |
| Route, auth, validate | Rust | measure in P03 |
| Python call (eager asyncio Task) | Python | 0.41 us for the bare call. The whole Python lane costs about 8 us more per request than the native lane ([P05](records/P05.md)) |
| JSON out | Rust | not measured alone |
| Memory per worker | | 40 MiB target |

## Same-work rule for every server

`GET /v1/orders?limit=2`, bearer auth, alternating tenants, fixed in-memory store, identical response bytes, the old harness's 20 correctness checks. No database until P17. P19 repeats with PostgreSQL.

## Go parity rules (carried from old `T.md`)

- Use fresh paired Go trials on the same Linux host, same limits, same work.
- Require at least 95% of Go throughput, at most 110% of Go p99 and CPU time per success, and at most 125% of Go peak RSS.
- Require zero wrong responses, tenant failures, leaks and unexpected errors.
- Compare medians over five shuffled repetitions. Real-Linux runs: 30 s warmup, 120 s timed.
- Check 1 and 8 clients on the in-memory and PostgreSQL APIs before promotion. Measure 32, 128, 512 clients, fixed rates, multicore scaling, overload recovery and a one-hour soak separately.
- WSL numbers are development evidence only.
- Never silently replace user Python logic. Report native, callback and compatibility lanes separately.
- Keep a reproducible legacy peer outside the live code for comparisons.

Note: the old file asked for at most 125% of Go RSS. The plan's P05 gate does not gate memory, it reports it. P47 applies the full rules above.

## P05 gate (WSL screening)

One server CPU. 1, 8 and 64 clients. Five shuffled rounds of 5 s warmup and 20 s timing, about 40 minutes with nothing else running. The load client gets its own physical cores and its CPU use is recorded. At 8 and 64 clients a trial counts only if the server, not the client, is the limit.

| Lane | Throughput vs Go HTTP/3 | p99 and CPU per request vs Go HTTP/3 | Wrong answers |
| --- | --- | --- | --- |
| Native | at least 100% | at most 100% | 0 |
| Python handler | at least 95% | at most 110% | 0 |

Reported, not gated: Go HTTP/1.1 with TLS, FastAPI, bare Rust, memory. If a lane misses, profile and fix for up to two rounds, then report the true numbers and options. The gate is not lowered. P47 repeats it on real Linux before any public claim.

## Method

| Rule | Detail |
| --- | --- |
| Harness | `../Vector Test/Test 3` (outside this repo, the owner's choice). Based on tag `vector1-final`, `verification/http_bench/`, rewritten for HTTP/3 |
| Checker | Client checks every response. `curl --http3-only` is a second checker |
| Planted errors | Wrong bodies must be caught by the client |
| Order | Shuffled per round |
| Noise | Nothing else running. Record CPU model, kernel, governor |
| Output | Raw results stay in `Test 3/results/`. Medians and spread go in `records/` |

## Limits to accept

- Heavy Python logic stays Python speed.
- Memory above Go with few clients: Python itself needs about 27 MB before the first client. One process against Go: 161% at 64 clients, 117% at 256, 83% at 1,024 (P11). Each worker process needs that start amount again, so four workers need about five times the memory of Go. The P47 rule allows 125%. The owner decides about this before P47.
- Go HTTP/1.1 may beat all HTTP/3 servers on tiny local requests.
