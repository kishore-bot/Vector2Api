# Lists, pages, search and changes

The words of `@db` with one app that uses them. Models and keys are in
[database.md](database.md).

```toml
[modules]
use = ["db", "sqlite"]

[db]
kind = "sqlite"
name = ":memory:"
```

```python
from dataclasses import dataclass
from typing import Annotated

from vector2 import App, Conflict, command, query, unit
from vector2.db import (
    Deleted, Model, Searchable, add, change, check, count, db, find, get, key, optional, page, remove, save, version,
)
from vector2.fields import MaxLen, Range


class Task(Model):
    id: int = key()
    title: Annotated[str, Searchable()]
    done: bool = False
    stars: int = 0
    deleted_at: Deleted = None
    version: int = version()


@dataclass
class NewTask:
    title: Annotated[str, MaxLen(200)]


@dataclass
class Rename:
    title: Annotated[str, MaxLen(200)]
    version: int


@dataclass
class TaskOut:
    id: int
    title: str
    done: bool
    stars: int
    version: int


@dataclass
class TaskPage:
    items: list[TaskOut]
    next: str | None


@unit(path="/tasks")
class Tasks:
    @db
    @command(path="/", public=True)
    def create(self, new: NewTask) -> TaskOut:
        task = add(Task(title=new.title))
        return get(Task, task.id, into=TaskOut)

    @db
    @query(path="/", public=True)
    def listed(self, text: str | None = None, done: bool | None = None,
               size: Annotated[int, Range(1, 100)] = 20, cursor: str | None = None) -> TaskPage:
        return page(
            Task,
            into=TaskPage,
            where=[optional(Task.title.contains(text, case=False)), optional(Task.done == done)],
            order=[Task.stars.desc(), Task.id],
            size=size,
            cursor=cursor,
        )

    @db
    @query(path="/search", public=True)
    def search(self, text: str) -> list[TaskOut]:
        return find(Task, into=TaskOut, where=[Task.title.search(text)], order=Task.id, limit=20)

    @db
    @query(path="/open", public=True)
    def left(self) -> int:
        return count(Task, where=[Task.done == False])

    @db
    @command(path="/{id}/rename", public=True)
    def rename(self, id: int, new: Rename) -> TaskOut:
        save(Task, id, version=new.version, title=new.title)
        return get(Task, id, into=TaskOut)

    @db
    @command(path="/{id}/finish", public=True)
    def finish(self, id: int) -> TaskOut:
        task = get(Task, id, lock=True)
        check(task.done == False, Conflict("this task is done already"))
        save(Task, id, done=True)
        return get(Task, id, into=TaskOut)

    @db
    @command(path="/{id}/star", public=True)
    def star(self, id: int) -> None:
        change(Task, where=[Task.id == id], stars=Task.stars + 1)

    @db
    @command(path="/{id}/remove", public=True)
    def drop(self, id: int) -> None:
        remove(Task, where=[Task.id == id])


app = App(Tasks)
```

```http
POST /tasks {"title": "Buy green tea"} -> 200 {"id": 1, "title": "Buy green tea", "done": false, "stars": 0, "version": 1}
POST /tasks {"title": "Call Ann"} -> 200
POST /tasks {"title": "Green paint"} -> 200
POST /tasks/3/star -> 200
GET /tasks/search?text=green -> 200
GET /tasks?text=GREEN&size=1 -> 200
POST /tasks/1/rename {"title": "Buy black tea", "version": 1} -> 200 {"id": 1, "title": "Buy black tea", "done": false, "stars": 0, "version": 2}
POST /tasks/1/rename {"title": "Buy no tea", "version": 1} -> 409
POST /tasks/2/finish -> 200
POST /tasks/2/finish -> 409
GET /tasks/open -> 200 2
POST /tasks/1/remove -> 200
POST /tasks/1/star -> 200
GET /tasks?done=false -> 200
GET /tasks/open -> 200 1
```

`into=TaskOut` reads only the fields of that class, so the mark of a removed row never
leaves the database. Without it the words give whole rows: `-> Task`,
`-> list[Task]`, `-> Page[Task]`.

## Conditions

`where=` takes one condition or a list; a list means "and".

| Write | Means |
| --- | --- |
| `Task.done == False`, `!=`, `<`, `<=`, `>`, `>=` | compare with a value, an argument or a field of an earlier row |
| `Task.deleted_at == None` | the field is empty |
| `Task.id.in_(ids)` | one of a list argument |
| `Task.id.in_(find(Label.task_id, where=[...]))` | one of the values that another query gives, in the same statement |
| `Task.title.contains(text)`, `.starts_with(text)` | part of a text; `case=False` without regard to case |
| `Task.title.search(text)` | words, see below |
| `a \| b`, `a & b`, `~a` | or, and, not. Put brackets around each side |
| `optional(Task.done == done)` | left out when the argument is `None` |

Write `&`, `|` and `~`, not `and`, `or` and `not`: Python cannot hand those on, and
the start says so.

## Order and limits

`order=` takes a column, `Task.stars.desc()`, or a list. Without `order=` the order
is whatever the database gives, so a list for people always names one. `find` gives
at most 1,000 rows when it has no `limit=`; 10,000 is the largest.

## Pages

`page` answers `{"items": [...], "next": "..."}`. The client sends `next` back as
`cursor`, with the same filters, until `next` is `null`.

It goes on behind the last row that was shown, so page 1,000 costs as much as page
2, and a row that somebody adds meanwhile moves nothing. There is no "page 7" and no
total: ask `count` for the total when you really show it. What the cursor tells a
client is in [database.md](database.md#the-cursor-of-a-page): a field that the list sorts
by must be in the answer, or the start asks for a key.

## Search: `Searchable()`

`contains` compares every row. For many rows mark the field `Searchable()` and use
`.search(text)`: the migration makes an index of words.

- It finds whole words without regard to case: `green` finds "Green paint", `gre` does
  not.
- At most 16 words and 200 characters, otherwise 422.
- MongoDB takes one `search` in a query, and none inside `|` or `~`.

## Changes

- `save(Task, id, title=...)` writes the named fields of one row. A row that is not
  there is `NotFound` (404).
- `change(Task, where=[...], ...)` writes the same values into every row that
  matches, also none. `stars=Task.stars + 1` counts in the database, so two
  requests at the same moment both count.
- `set_many` gives many rows each its own values: [database.md](database.md#many-rows-each-with-its-own-values-set_many).
- `get(Task, id, lock=True)` keeps the row for this transaction. Use it when a `check` on the
  row decides about the write, as `finish` does.
- `check(condition, error)` ends the function with your error, and nothing of the
  transaction stays.

## Two people edit the same row: `version()`

The client reads `version`, and sends it back with its change. `save(...,
version=...)` refuses with `Conflict` (409) when somebody else has saved in between,
so no change is lost without a word. Every write counts the field up by itself.

## Rows that only look deleted: `Deleted`

With a field `deleted_at: Deleted = None`, `remove` writes the time into it, and the row stays. All other
words act as if it were gone, also `get`, `count` and links from other tables. To
take the data of a person away for good there is [userdata.md](userdata.md).
