# Answers

The line above a method and its types say all about a route: what comes in,
what success is and what can go wrong. None of it stands in the body. It is read
once, at the start, so a request pays for it only with what it writes.

## One example

```python
from dataclasses import dataclass
from typing import Annotated

from vector2 import App, Created, MaxLen, MinLen, Wrapped, command, service, unit
from vector2.errors import VectorError


@dataclass
class NewTask:                       # DTO in
    title: Annotated[str, MinLen(1), MaxLen(200)]


@dataclass
class Task:                          # what the app keeps
    id: int
    title: str
    owner_note: str = "only for us"


@dataclass
class TaskOut:                       # DTO out: `owner_note` never leaves
    id: int
    title: str


class TitleTaken(VectorError):
    """Another task has this title."""

    status = 409
    code = "E_TITLE_TAKEN"


@service
class TaskStore:
    def __init__(self) -> None:
        self.titles: list[str] = []

    async def create(self, title: str) -> Task:
        if title in self.titles:
            raise TitleTaken("choose another title")
        self.titles.append(title)
        return Task(len(self.titles), title)


@unit(path="/tasks")
class Tasks:
    store: TaskStore

    @command(path="/", public=True, success=Created("/tasks/{id}", message="Task added"),
             errors=[TitleTaken])
    async def add(self, new: NewTask) -> TaskOut:
        return await self.store.create(new.title)      # gives a Task, not a TaskOut


app = App(Tasks, answer=Wrapped)
```

The store may as well be a `@repo` whose `@db` function gives a table row: the
rule is the same.

```http
POST /tasks {"title": "tea"} -> 201 {"success": true, "message": "Task added", "data": {"id": 1, "title": "tea"}}
POST /tasks {"title": ""} -> 422
POST /tasks {"title": "tea"} -> 409
```

`public=True` keeps the example short; a real write says `allow=`.

## DTO in

A parameter with a dataclass is the JSON body. It is checked before the method
runs. See [types](types.md).

Answers that are not JSON, and headers or cookies made at run time, are on
[files_out](files_out.md).

## DTO out

The return type is a promise: **only its fields leave the app.** A method may
return a table row or another class that has all of them in the same types; the
other fields are dropped. Nested classes, lists, tuples, unions, generic classes
and the items of a `@stream` follow the same rule. So do `session.send`, the
value of a `@state`, the parts of an `@event` and the dataclass of an
`@on_error(status=)` method, and so does the result of a method that a module
runs, such as `@person_export`.

With `-> TaskOut | str`, a value that fits no member is a 500: a list or tuple
that holds rows is not written.

- A field is missing or has another type: a 500, and the log names the route and
  the field. When the method hands on a `@db` function, as above, the start
  stops instead.
- A route that the engine answers without Python needs the same type on the
  route and on its `@db` function. When they differ, Python answers and drops the
  other fields. To read only the columns that go out, say it in the database
  function: `find(Task, into=TaskOut)` and `-> list[TaskOut]`.

## Success

`success=` on `@query` and `@command`. Without it the status is 200.

| Word | Status | Also |
| --- | --- | --- |
| `Ok()` | 200 | |
| `Created(location="/tasks/{id}")` | 201 | the `Location` header |
| `Accepted()` | 202 | |
| `NoContent()` | 204 | no body; the method returns `None` |

Each name in `location` is a part of the route's path, or a field of the answer
that is an `int`, `str`, `bool` or `UUID` and never `None`. Values are encoded
for a URL.

The names of the fields in an answer are those of the class, unless `Json()` or
`json_names="camel"` says others: see
[types](types.md#other-names-in-json). `Header(name, value)` below is a header of
an answer; `Header("X-Shop")` on a parameter reads one of a request (see
[handlers](handlers.md#where-a-value-comes-from)).

Each takes `headers=[Header("Cache-Control", "no-store")]`: fixed values, checked
at the start. Headers that the engine writes itself, such as `Content-Type`,
`ETag` or `Set-Cookie`, are refused.

`HEAD`, `ETag`, `once=True` (a repeated request gets the same status and
`Location`), compression and `share=True` work as before. A call by a module,
such as GraphQL, gets the data alone; there is no status there.
In a test, `client.get(...).status` and `client.post(...)` show what a client
sees; `client.call` gives the data.

## Errors

`errors=[TitleTaken, NotFound]` lists classes of `VectorError`. They stand in
OpenAPI (status, code and the first line of the docstring), in
`vector2 explain --json`, and with it in the data of the VS Code extension. In
the flavor `dev`, an own error class that a route raises without naming it is
said once in the log. Other flavors check nothing.

## After the answer: `@on_success`

A method of a unit or a service that hears of a route once it has answered:

```python
@service
class Followers:
    mailer: Mailer

    @on_success(Tasks.add)
    async def added(self, task: Task, call: Call, caller: Caller | None, log: Inject[Audit]) -> None:
        await self.mailer.tell(task.title)
```

- The first parameter is **what the method returned**, here the `Task` with all
  its fields, not the `TaskOut` that went out. The others are given by type:
  `call: Call`, `caller: Caller` (`Caller | None` for a public route) and
  `Inject[...]`. The service's own attributes are filled in as always.
- It runs **after the commit and after the answer was handed to the network**,
  so it cannot change the answer and the client does not wait for it. It has a
  scope and a transaction of its own, which commits when the method ends.
- Nothing runs for an error, a refused request, a stream or a session, and a
  repeated `once=True` request. A route with a step of a module around it, such
  as `@paid`, cannot have it: the step may still refuse the answer, so the start
  stops. With `share=True` it runs once for the requests
  that shared one run.
- An error in it is logged and nothing else: no `@on_error`, no retry. It has
  the time of `[limits] request_deadline`, at most 1000 run at once (more are
  dropped, and the log says so), and a stop waits for them as long as
  `[limits] drain` allows.
- **It may be lost** when the process dies. Work that must happen belongs in a
  [`@job`](batches.md) or a durable [event](events.md).
- A service that only has such methods is named in `App(..., provide=[Followers])`
  or in its `Feature`; the log says so when it is not. In a feature it hears only
  of the routes of that feature.
- A route with a listener is answered by Python, also when it could be answered
  by the database alone; `vector2 explain` says why.

## A wrapper around every answer

The plain object is the default. `answer=` puts a wrapper around it:

```text
app = App(tasks, answer=Wrapped)        # every route
Feature(TaskApi, answer=Wrapped)        # the routes of a feature
@unit(answer=Wrapped)                   # the routes of a unit
@query(path="/{id}", answer=Plain)      # one route; the nearest one wins
```

`Wrapped` gives `{"success":true,"message":"OK","data":...}`. The message is that
of `success=`, else `"OK"`, `"Created"` or `"Accepted"`. An own form is a
dataclass with one field of its type `T`; its fields come in their order:

```python
@dataclass
class House[T]:
    ok: Annotated[bool, IsSuccess()]
    text: Annotated[str, MessageText()]
    result: T
```

An error of a wrapped route has the same form, with `error` in place of the data,
also the engine's own 401, 403, 404, 413, 422 and 429:

```json
{"success":false,"message":"there is no such Task","error":{"code":"E_NOT_FOUND"}}
```

- A path that no route serves answers in the form of `App(answer=...)`.
- `errors = "problem"` and a wrapper together are refused at the start.
- A 204 has no body. `message=` is a fixed text; it is not translated. The
  message of an error is translated by the module `languages` as always.
- A route with `answer=Plain` in a wrapped app keeps the plain shapes.

These are **never** wrapped, because other programs expect their form: streams,
sessions, files, `/openapi.json`, `/healthz`, and the routes of modules (OAuth,
`/auth/*`, webhooks, MCP, A2A, GraphQL, gRPC, OGC). A module that calls a route
gets the data alone.
