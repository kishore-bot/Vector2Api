# Modules

The engine is small on purpose: it serves typed handlers and nothing else. A
database, a CSV reader or an AI gateway is a module that you add when you need it.
Each one is compiled already, so you need no Rust.

## Add one

```bash
vector2 install csv
```

The file comes from the release on GitHub that your `vector2api` belongs to. The package
holds the SHA-256 of every module, and uv or pip refuses a file with another one.

**Never install a module by its name** (`pip install vector2api-csv`): on PyPI only
`vector2api` is ours, and anybody can take the other names. That is why the command writes
the address and the hash of the file into `pyproject.toml`, once for Linux and once for
Windows. `uv sync` and `uv lock` then work on every computer.

`vector2 install csv --from FOLDER` takes the wheels of a folder and needs no network. An
engine that you built yourself belongs to no release and needs it.

The command does three things: it installs the wheel, adds it to the
dependencies in `pyproject.toml`, and names it in `vector.toml`:

```toml
[modules]
use = ["csv"]
```

It uses `uv`. Without `uv` it falls back to `pip` and says so.

An installed module that is not in `use` is not loaded and costs nothing.

## Take one out

```bash
vector2 remove csv
```

This undoes the three steps. It refuses, and changes nothing, while a file of your
project still imports the module or another module needs it.

## See what there is

`vector2 list` shows what is installed, what you can add and what is not built yet.
`vector2 info csv` shows what one module does, needs and gives.

## Settings of a module

A module reads the section with its own name in `vector.toml`. A wrong key stops
the app before it serves, and `vector2 check` finds it too.

## For the author of a module

In `module.toml`:

- `[door]` with `before`, `after`, `headers`, and if wanted `max_body` and `rate`: a
  step around each route of the app that is marked with
  `__vector_door__ = ("NAME", options)`. `before` lets the handler run or answers
  instead; `after` is told how it ended.
- `paths = "NAME.paths/1"`: asked once when the server is made. It answers at once,
  with a list of `[method, path, service, [[key, value], ...]]`, checked like
  `[[routes]]`, without `mount`. It may read `engine.routes/1` and `engine.works/1` in `prepare`.
- `[[sessions]]`: a live session (WebSocket) that a service of the module serves.
  See [sessions_live.md](sessions_live.md#sessions-of-modules).
- `fresh = "5m"` on a route without `public`: the login of the caller is at most this
  old, or the engine answers 401 as for `fresh=` of a handler ([login.md](login.md#a-fresh-login-for-dangerous-routes)).
- `trailers = true` on a route: the last item of its body flow may be
  `[[name, value], ...]`, sent as trailers over HTTP/2 and HTTP/3. For a complete
  body the answer is `[status, headers, BYTES, [[name, value], ...]]`.
- `engine.open/1` in `uses`: `[route, asker handle or NULL, input]` gives a `@stream`
  route as a flow, after the checks of the route. First the status, then one JSON
  item (BYTES) each; after a refusal its body. Ending the flow ends the handler.
- `engine.may_call/1` in `uses`: the arguments of `engine.call/1`, without reading the input and without
  running anything. NULL when the caller may call the route (login, `allow=`, the age of the login; not
  guards), else the `[status, body]` of the refusal. Ask it before you read a large or costly message.

Back to [start.md](start.md).
