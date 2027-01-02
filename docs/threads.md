# Slow plain code

An `async def` handler shares one thread with every other request of the worker.
Code that waits without `await`, or that calculates for long, stops them all. Put it
into a method of its own with `@on(...)`, and await it:

```python
from vector2 import App, blocking, cpu, on, query, service, unit


@service
class Reports:
    @on(blocking)
    def read(self, name: str) -> str:
        with open(name, encoding="utf-8") as file:
            return file.read()

    @on(cpu)
    def count(self, text: str) -> int:
        return len(set(text.split()))


@unit
class Words:
    reports: Reports

    @query(public=True)
    async def different(self) -> int:
        text = await self.reports.read("words.txt")
        return await self.reports.count(text)


app = App(Words)
```

| | For | Threads |
| --- | --- | --- |
| `@on(blocking)` | what waits: files, a library without `async`, `time.sleep` | 32 |
| `@on(cpu)` | what calculates: a PDF, a picture, a large table | one for each core |

Nothing is needed in `vector.toml`. Other numbers:

```toml
[pools]
blocking = 64   # 1 to 1024
cpu = 4
```

It also works on a handler (`@query(...)` above `@on(blocking)`), on a plain function
and on an `@on_start` method.

## What to know

- The method is a normal `def`. An `async def`, a `yield` and a `@db` function are
  refused at the start.
- Nothing can be awaited in the thread: no database, no other module and no other
  `@on`. Ask first, in the `async def`, and hand the values over.
- When all threads work, up to 8 calls for each thread wait. The next one raises
  `Unavailable`, which the client sees as 503.
- When the client leaves or the deadline passes, a call that waits is dropped. One
  that runs goes on to its end: Python cannot stop a thread.
- Two calls may run at the same moment. An object that both change needs a
  `threading.Lock`.
- `@on(cpu)` keeps the other requests going, but plain Python calculates on one core
  at a time, whatever the number of threads. Libraries that calculate in C or Rust
  (numpy, Pillow, a hash) mostly use more cores. More plain Python at once:
  `[server] workers`.
- Threads are made at the first call and end after a minute without work.

The log names code that needs this: "... held up all requests for at least 340 ms".
`slow_step` in `[limits]` is the limit for it.
