# 06. Performance

## Where we are

| Result | Status |
| --- | --- |
| HTTP/3 engine, routing, TLS, JSON checks and the PostgreSQL driver in Rust | Built (P02 to P06, P17) |
| Native query lane: a declared page runs with no Python | Built (P19) |
| One hour without errors: 98.6 million requests, 27,392 per second, memory flat | Built (P46) |
| Fair comparison with Go | Planned (P47) |

## The rule: measure, then move

No code moves to Rust only because it looks slow. Each step:

1. **Measure** with the profiler (P32) and Pulse under a fixed load test.
2. **Pick** the part with the largest share of time per request.
3. **Move** only that part to Rust, behind the same Python API. App code doesn't change.
4. **Prove** it with the same load test: faster, and the same results.

## Likely candidates (after P47 shows the real numbers)

| Part | Why it may be slow | Idea |
| --- | --- | --- |
| Jobs: claim and finish | Python per job | Claim and lease loop in Rust |
| Events: outbox relay | Python per event | Batch relay in Rust |
| Cache hit | 4.73 µs in Python (P37) | Cache lookup in Rust, below 1 µs |
| JSON out | Python objects to bytes | Encoding in Rust for `Model` and dataclasses |
| Permission and tenant checks | Python per request | Precompiled checks in Rust |
| GraphQL parsing | Python library | Rust parser, same limits |

## Goals

| Goal | Measure |
| --- | --- |
| Faster than or equal to Go for the same handler | P47 method, rerun after each change |
| Memory at most 125% of Go | P47 |
| Python handler cost per request goes down with each step | Profiler, before and after |
| No step makes an app without that feature slower | The zero-cost test from P36 and P37 |

## Rules

- Rust code is safe Rust. `unsafe` only with a written reason and a test.
- C and C++ only where a library needs them. Sanitizers run on all native code.
- Every speed claim in the docs has a script that anyone can rerun, and the machine details.
