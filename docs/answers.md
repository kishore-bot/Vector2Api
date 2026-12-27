# Answers

The line above a method and its types say all about a route: what comes in,
what success is and what can go wrong. None of it stands in the body. It is read
once, at the start, so a request pays for it only with what it writes.

## One example

```python
from dataclasses import dataclass
from typing import Annotated

from vector2 import App, Created, MaxLen, MinLen, NoContent, Wrapped, command, query, repo, unit
from vector2.db import Model, add, db, get, key
from vector2.errors import NotFound, VectorError


class Task(Model):
    id: int = key()
    title: str
    owner_note: str | None = None


@dataclass
class NewTask:                       # DTO in
    title: Annotated[str, MinLen(1), MaxLen(200)]


@dataclass
class TaskOut:                       # DTO out: `owner_note` never leaves
    id: int
    title: str


class TitleTaken(VectorError):
    """Another task has this title."""

    status = 409
    code = "E_TITLE_TAKEN"


@repo
class TaskRepo:
    @db
    def create(self, title: str) -> Task:
        return add(Task(title=title))


@unit(path="/tasks")
class Tasks:
    repo: TaskRepo

    @command(path="/", allow="tasks:write", success=Created("/tasks/{id}", message="Task added"),
             errors=[TitleTaken])
    async def add(self, new: NewTask) -> TaskOut:
        return await self.repo.create(new.title)      # gives a Task, the table


app = App(Tasks, answer=Wrapped)
```

## DTO in

A parameter with a dataclass is the JSON body. It is checked before the method
runs. See [types](types.md).

## DTO out

The return type is a promise: **only its fields leave the app.** A method may
return a table row or another class that has all of them in the same types; the
other fields are dropped. Nested classes, lists, tuples, unions, generic classes
and the items of a `@stream` follow the same rule.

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

Each takes `headers=[Header("Cache-Control", "no-store")]`: fixed values, checked
at the start. Headers that the engine writes itself, such as `Content-Type`,
`ETag` or `Set-Cookie`, are refused.

`HEAD`, `ETag`, `once=True` (a repeated request gets the same status and
`Location`), compression, `share=True` and `@paid` work as before. A call by a
module (MCP, A2A, GraphQL, gRPC) gets the data alone; there is no status there.
In a test, `client.get(...).status` and `client.post(...)` show what a client
sees; `client.call` gives the data.

## Errors

`errors=[TitleTaken, NotFound]` lists classes of `VectorError`. They stand in
OpenAPI (status, code and the first line of the docstring), in
`vector2 explain --json`, and with it in the data of the VS Code extension. In
the flavor `dev`, an own error class that a route raises without naming it is
said once in the log. Other flavors check nothing.

## A wrapper around every answer

The plain object is the default. `answer=` puts a wrapper around it:

```python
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
