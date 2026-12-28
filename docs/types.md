# Types

Every body and every answer is a class. Use `@dataclass`. A `dict` is refused,
because its fields have no names and no types for the engine to check.

## Bodies and answers

Only the fields of the return type leave the app: see [answers](answers.md).

```python
from dataclasses import dataclass, field
from typing import Annotated

from vector2 import App, Email, MaxLen, MinLen, Pattern, Range, command, unit


@dataclass
class NewUser:
    name: Annotated[str, MinLen(1), MaxLen(40)]
    age: Annotated[int, Range(min=0, max=150)]
    email: Email
    nick: Annotated[str, Pattern(r"[a-z0-9_]+")] | None = None
    tags: list[str] = field(default_factory=list)


@dataclass
class User:
    id: int
    name: str


@unit
class Users:
    @command(public=True)
    def create(self, new: NewUser) -> User:
        return User(1, new.name)


app = App(Users)
```

```http
POST /users/create {"name":"ann","age":30,"email":"ann@example.com"} -> 200 {"id":1,"name":"ann"}
POST /users/create {"name":"","age":30,"email":"ann@example.com"} -> 422
POST /users/create {"name":"ann","age":200,"email":"ann@example.com"} -> 422
POST /users/create {"name":"ann","age":30,"email":"nope"} -> 422
POST /users/create {"name":"ann","age":30,"email":"ann@example.com","role":"x"} -> 422
```

- A field with a default may be left out. `tags` is `[]` when the body has none.
- A `| None` field may be sent as `null`. It may be left out only when it has a
  default: write `nick: str | None = None`. Without one it is required.
- The answer is the same kind of class. `User` becomes `{"id":1,"name":"ann"}`.
- Answers may also be an `int`, a `str` or a list of classes. A `dict` answer
  is refused at start.

## Field rules

Write a rule inside `Annotated`. The engine reads the numbers once and checks
every request.

| Rule | Type | Meaning |
| --- | --- | --- |
| `Range(min, max)` | `int`, `float`, `timedelta` | Both limits are inclusive. Leave one out: `Range(min=1)`. |
| `MinLen(n)` | `str`, list, set | At least `n` characters or items. |
| `MaxLen(n)` | `str`, list, set | At most `n` characters or items. Without it a `str` may have 4096 characters and a list 1000 items. |
| `Pattern(regex)` | `str` | The whole text must match the regular expression. No look-around. |
| `Schemes("https")` | `str` | A URL with one of these schemes. |
| `Email` | `str` | An e-mail address. |
| `Url` | `str` | An `http` or `https` URL. |

`Email` and `Url` are ready-made types: `email: Email`, `site: Url | None = None`.

## Times, durations and sets

```python
from dataclasses import dataclass, field
from datetime import time, timedelta
from typing import Annotated

from vector2 import App, Range, command, unit


@dataclass
class Shift:
    start: time
    length: Annotated[timedelta, Range(min=timedelta(0), max=timedelta(hours=12))]
    days: set[str] = field(default_factory=set)


@unit
class Shifts:
    @command(public=True)
    def plan(self, new: Shift) -> Shift:
        return new


app = App(Shifts)
```

```http
POST /shifts/plan {"start":"14:30","length":"PT5400S","days":["tue","mon"]} -> 200 {"start":"14:30:00","length":"PT1H30M","days":["mon","tue"]}
POST /shifts/plan {"start":"14:30+01:00","length":"PT1H"} -> 422
POST /shifts/plan {"start":"14:30","length":"P1M"} -> 422
POST /shifts/plan {"start":"14:30","length":"-PT1H"} -> 422
POST /shifts/plan {"start":"14:30","length":"PT1H","days":["mon","mon"]} -> 422
```

They work wherever `date` and `list` do: bodies, answers, path, query, header,
cookie, forms, filter classes, `CookieSession` and the database.

**`datetime.time`** is `"14:30:00"`, with up to 6 digits of a second. The
seconds may be left out on the way in, never on the way out. There is no time
zone: `Z` or `+01:00` is a 422, and a `time` with `tzinfo` is not written. In the
API description it is `format: time-local` with a `pattern` (`format: time` of
JSON Schema asks for an offset).

**`datetime.timedelta`** is an ISO 8601 duration as in RFC 3339 appendix A:
`PT1H30M`, `P2DT3S`, `PT0.5S`, `P2W`.

- Days, hours, minutes, seconds; weeks alone are accepted. No years and no
  months: they are not always as long.
- A leading `-` makes it negative. `Range(min=timedelta(0))` refuses that.
- On the way out there is one spelling: days, then `T`, hours, minutes,
  seconds; nothing is `PT0S`.
- At most 106751991 days (64 bits of microseconds). Larger is a 422.

**`set[T]` and `frozenset[T]`** hold single values: `int`, `float`, `str`,
`bool`, `UUID`, `Decimal`, `date`, `datetime`, `time`, `timedelta`, an `Enum` or
a `Literal`. Not classes. In JSON it is an array.

- The same value twice is a 422 that names its place (`days[1]`). "The same" is
  as Python says: `1.5` and `1.50`, or one moment in two zones.
- It is written in order, so the same set is always the same bytes (and the same
  `ETag`). An `Enum` is ordered by its value.
- `MinLen` and `MaxLen` count the items.
- In the query or a header write `Annotated[set[int], Query()]`, as for a list.

## A check over several fields

Write it in `__post_init__` of the class. Raise `ValueError` or `Invalid`:

```python
from dataclasses import dataclass


@dataclass
class Span:
    low: int
    high: int

    def __post_init__(self) -> None:
        if self.low > self.high:
            raise ValueError("low is above high")
```

The client gets 422, with one entry of `fields` for each object that refused:
`field` is the place of the object (`span`, `more[1]`, empty for the whole
body), `rule` is `check`, and `message` is the text of the error. So write no
value of the request into it that must not come back.

It runs when every field fits its type and rules. A class is not built when a
class inside it refused. Another `VectorError` raised there, such as `Forbidden`,
keeps its own status. Every other exception is a 500, and the traceback is in the
log. It is for the body of a route; a session message and the arguments of a
job are not answered this way. A route with such a class always runs in Python.

## Other names in JSON

Python writes `first_name`, many clients write `firstName`. Say it once:

```python
from dataclasses import dataclass
from typing import Annotated

from vector2 import App, Json, command, unit


@dataclass
class NewUser:
    first_name: str
    mail: Annotated[str, Json("e-mail")]


@unit
class Users:
    @command(public=True)
    def create(self, new: NewUser) -> NewUser:
        return new


app = App(Users, json_names="camel")
```

```http
POST /users/create {"firstName":"Ann","e-mail":"a@b"} -> 200 {"firstName":"Ann","e-mail":"a@b"}
POST /users/create {"first_name":"Ann","e-mail":"a@b"} -> 422
```

- `json_names="camel"` stands on `App`, `Feature` or `@unit`; the nearest wins,
  and `"python"` turns it off again. `Json("name")` on a field wins over it, and
  counts also without it.
- It counts for bodies, [forms](forms.md) and answers, also nested classes, pages, a wrapper of
  `answer=`, the items of a stream, the problems in `fields` and the OpenAPI
  document.
- Names of the query are named the same way (`page_size` is `?pageSize=`, and
  so are the fields of a filter class). Path, header and cookie names are not.
- Two names that become one are refused at the start.
- Python names stay everywhere else: jobs, events, calls between services,
  messages of a `@session`, the dataclass of an `@on_error(status=)` answer, and
  in a test with `client.call`. `client.get` and `client.post` speak as a client
  does. `client.call` renames by key alone, so it can be wrong when one Python
  name has two names outside on one route.
- The names are made at the start. A route without Python stays without Python:
  its answer gets the new keys in one pass over the bytes. When one Python name
  is renamed in one class of an answer and not in another, that route runs in
  Python.

## What a wrong body gives back

A body that breaks a rule gets 422 and `E_VALIDATION`. Each problem is one entry
in `fields`, with the place (`body`, `path` or `query`), the field, the name of
the rule, its number when it has one, and the message. A body that is not JSON
gets 400 and `E_BAD_REQUEST`. See [errors.md](errors.md).

```json
{"error":{"code":"E_VALIDATION","message":"the request is not valid","fields":[{"in":"body","field":"name","rule":"min_length","limit":1,"message":"must have at least 1 character"}]}}
```

Other cases the engine reports the same way:

| Case | `field` | `message` |
| --- | --- | --- |
| A value of the wrong type, such as `"tags": "x"` | `tags` | `must be a list` |
| A field the class does not have | `extra` | `is not a known field` |
| A bad value in the path, such as `/orders/abc` | `id` | `must be a whole number` |
| A text that is not JSON | `` (empty) | `is not valid JSON (line 1, column 11)` |
| A `Pattern` that does not match | `code` | `does not have the expected form` |
| An e-mail that is not valid | `mail` | `must be an e-mail address` |
| A URL with another scheme | `site` | `must be a URL that starts with http:// or https://` |

A body with another content type gets 415 `E_MEDIA_TYPE`. A command with no
body at all gets the same 415.

The rules are the same for a body, the path, the query string, headers and
cookies. A path value takes one simple type, such as `int`, `str` or `bool`. A
query value or a header may also be a list of one simple type, and `Query()`
reads a dataclass field by field: see [where a value comes
from](handlers.md#where-a-value-comes-from). A union is refused at start, and so
is a `Secret` in the path or the query.

## Refused at start

These stop the app before it serves anything, with a message that names the
method:

```text
error: Orders.recent returns dict. Return a dataclass, so the fields have names and types.
```

Other start-up checks come from the same place: a missing type hint, a default
that breaks its own rule, or two handlers on one path.

Back to [start.md](start.md) or [handlers.md](handlers.md).
