# Forms and files that come in

A body class with `Form()` is read from `application/x-www-form-urlencoded` or
`multipart/form-data`, as a website or `curl -F` sends it. It is read once, at
the start, and a route without a form pays nothing.

```python
from dataclasses import dataclass, field
from typing import Annotated

from vector2 import App, Form, MaxLen, MaxSize, Types, Upload, command, unit


@dataclass
class NewPhoto:
    title: Annotated[str, MaxLen(100)]
    photo: Annotated[Upload, MaxSize("5 MB"), Types("image/png", "image/jpeg")]
    notes: Annotated[list[Upload], MaxSize("100 KB"), MaxLen(3)] = field(default_factory=list)
    tags: list[str] = field(default_factory=list)


@dataclass
class PhotoOut:
    title: str
    bytes: int
    kind: str
    notes: int


@unit(path="/photos")
class Photos:
    @command(path="/", public=True)        # a real app says allow=
    async def add(self, new: Annotated[NewPhoto, Form()]) -> PhotoOut:
        data = await new.photo.read()      # or new.photo.open(), or save(), see below
        return PhotoOut(new.title, len(data), new.photo.content_type, len(new.notes))


app = App(Photos)
```

```sh
curl -F title=cat -F photo=@cat.png -F tags=a -F tags=b https://localhost:8443/photos
```

## Fields

A field is one value (`str`, `int`, `float`, `bool`, `date`, `datetime`, `UUID`,
`Decimal`, an `Enum`, a `Literal`, `Secret`), a list of them (the name is sent
once for each item), `Upload` or `list[Upload]`. `| None` and defaults work as
in a JSON body, and so do the rules in `Annotated`. There are no nested classes:
send those as JSON. `Json("name")` and `json_names="camel"` name the fields as
in a [JSON body](types.md#other-names-in-json). A checkbox sends `on`, which is not a `bool`: give it
`value="true"`.

A wrong form is a 422 as for JSON, with `"in": "form"`, all problems at once. An
unknown field and a single field that is sent twice are refused. `__post_init__`
and `@on_error(Invalid)` work.

## `Upload`

| | |
| --- | --- |
| `filename` | What the client called the file. It is data: never use it as a path |
| `content_type` | What the first bytes say, or None |
| `claimed_type` | What the client said. Nobody checked it |
| `size` | Bytes |
| `await read()` | All of it. A file on disk is read on another thread |
| `open()` | A file object from the start |
| `pieces()` | Pieces of 64 KiB, `async for` |
| `await save(storage, path)` | Stores it in a [`Storage`](files.md). The engine sends it itself, in pieces of 64 KiB, on a thread of its own: no byte passes through Python. 8 saves of a tenant and 32 of a worker run at once, the others wait. A cancelled request throws the file away |

`MaxSize("5 MB")` bounds one file (`B`, `KB`, `MB`, `GB` of 1024). Without it
the bound is `[limits] max_body_bytes`. A list holds 10 files unless `MaxLen`
says otherwise, at most 100.

`Types(...)` looks at the **first bytes** and does not believe the client. It
knows `image/png`, `image/jpeg`, `image/gif`, `image/webp`, `application/pdf`,
`application/zip`, `application/gzip`, `video/mp4`, `video/webm`, `audio/wav`
and `audio/ogg`; others stop the start. It does not prove that the rest of the
file is good: a file can start like a PNG and hold something else. A `.docx` or
`.xlsx` is a zip.

## Where the bytes are, and the limits

The engine reads the form in Rust while it arrives; your method runs only when
all of it passed. A file up to 256 KiB stays in memory, and a request holds at
most about 1 MiB of files there. More goes to a file in the temporary folder
(`TMPDIR`, else `/tmp`) whose name is removed at once, so it is gone however the
request ends. Where `/tmp` is memory, point `TMPDIR` at a disk. That disk must
hold the largest form times the requests at once (`[limits] max_inflight`).

| Limit | Answer |
| --- | --- |
| All values that are not files: `[limits] max_body_bytes` | 413 |
| The whole body: that, plus `MaxSize` times the most files of each field | 413 |
| 1000 parts | 413; 1000 pairs in a urlencoded body: 400 |
| Part headers 8 KiB, a field name 200 bytes, a file name 1024 | 400 |
| A broken or unfinished body | 400 |
| A client that sends too slowly (`request_deadline`, and 1 s more for each 16 KiB) | 408 |

## Who may send it

Who may enter is checked before the body is read, with the same words as
everywhere. **Any website can send a form** to yours. When the caller is known by
a cookie (the login cookie, or `[security] session_cookie`), the request needs an
`Origin` of your server or of `[cors] origins`, or it is a 403. A cookie of your
own, set with `SetCookie`, is protected only by `SameSite=Lax`.

## What does not go with a form

`@query`, `once=True`, `share=True`, streams, sessions, a second body and a
step of a module such as `@paid` stop the start. A module cannot call the route
(MCP, A2A, GraphQL, gRPC): it gets a 415 that says so. `once=True` would compare
only the body that the engine has read whole, so it is not there for forms.
`vector2 test --fuzz` sends such a route forms with made-up values and small files
(with the first bytes of a type that `Types` names), from the same seed.

## Trying and testing

```sh
vector2 call POST /photos --form title=cat --form photo=@cat.png
```

```python
reply = await client.post("/photos", form={"title": "cat"}, files={"photo": ("cat.png", data)})
```
