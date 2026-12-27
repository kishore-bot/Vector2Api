# Answers that are not JSON

The return type says it. It is read once, at the start, and a route without it
pays nothing.

| Return type | The client gets |
| --- | --- |
| `-> Html` | `text/html; charset=utf-8` |
| `-> Text` | `text/plain; charset=utf-8` |
| `-> Annotated[bytes, Media("image/png")]` | the bytes, with that type |
| `-> Redirect` | 303, or 301, 302, 307, 308 |
| `-> File` | a file to save or show |
| `-> Reply[TaskOut]` | JSON, with headers and cookies made at run time |

A union works: `-> TaskOut | Redirect`. The `TaskOut` side follows the rules of
[DTO out](answers.md#dto-out). Errors are JSON as always.

## One example

```python
import html
from dataclasses import dataclass
from typing import Annotated

from vector2 import App, File, Header, Html, Media, Redirect, Reply, SetCookie, command, query, unit


@dataclass
class TaskOut:
    id: int
    title: str


@unit(path="/pages")
class Pages:
    @query(path="/hello", public=True)
    async def hello(self, name: str) -> Html:
        return Html(f"<p>Hello {html.escape(name)}</p>")

    @query(path="/logo", public=True)
    async def logo(self) -> Annotated[bytes, Media("image/png")]:
        return b"\x89PNG\r\n\x1a\n"

    @query(path="/invoice/{number}", public=True)
    async def invoice(self, number: int) -> File:
        return File.at("invoices", f"{number}.pdf")

    @query(path="/export", public=True)
    async def export(self) -> File:
        return File.of(b"id,title\n1,tea\n", "tasks.csv")

    @query(path="/old", public=True)
    async def old(self) -> Redirect:
        return Redirect("/pages/hello?name=you", 308)

    @command(path="/theme", public=True)
    async def theme(self) -> Reply[TaskOut]:
        return Reply(TaskOut(1, "tea"), headers=[Header("X-Shop", "a")], cookies=[SetCookie("theme", "dark")])


app = App(Pages)
```

```toml
# vector.toml
[answers]
folders = { invoices = "data/invoices" }   # below the folder of the app
redirects = ["https://pay.example.com"]    # other origins that a Redirect may name
```

## `Html`

The engine sends your text as it is. **You write safe HTML**: every value that a
user can reach goes through `html.escape`, or their script runs in the browser of
others. There are no templates.

## `File`

`File.at(folder, path)` reads a file below a folder of `[answers]`. `File.of(data,
name)` sends bytes that you have. `name=` changes what the client saves it as.

- The path cannot leave the folder: `..`, a path from the root, a name that starts
  with a dot, a backslash, a NUL and a link that points out are all 404. The
  kernel checks while it opens (`openat2`), so no file can be swapped in between.
  Linux only.
- It is sent with `Content-Disposition: attachment` and `nosniff`. A name that is
  not ASCII also goes as `filename*` (RFC 8187). `inline=True` shows it in the
  browser, only for images, PDF, plain text, audio and video. A page or an SVG is
  always saved, because a file of a user could run a script on your site.
- The type comes from the end of the name; an unknown one is
  `application/octet-stream`.
- `ETag`, `If-None-Match` (304), one `Range` (206, 416), `If-Range` and `HEAD`
  work. A file over 256 KiB is read in pieces of 64 KiB while the client takes
  them, never whole and never in Python, and it takes a place of `[limits]
  max_live` while it is sent.
- A file of `Storage` is not named this way. Give a `signed_url` for it
  ([files](files.md)), or `File.of(await storage.get(ref), name)` for a small one.

## `Redirect`

`Redirect(to)` answers 303; `Redirect(to, 307)` or `308` keeps the method and the
body. `to` is a path of your app, or an address whose origin `[answers]
redirects` names exactly. Everything else, such as `//evil.example`, a backslash,
a space, a line break or another site, is a 500 with the reason in the log: a
link to your site must not be able to land on another. Percent-encode what comes
from a user (`urllib.parse.quote`).

## `Reply`

- `headers=[Header(name, value)]`. The names that the engine writes are refused,
  such as `Set-Cookie`, `Location`, `Content-Type`, `Vary`, `ETag` and
  `Access-Control-*`.
- `cookies=[SetCookie(name, value)]` are `Secure; HttpOnly; SameSite=Lax; Path=/`
  unless you say otherwise. `max_age=`, `domain=`, `path=`, `secure=`,
  `http_only=`, `same_site=` change that. A value may have no space, quote, comma,
  semicolon or backslash: encode it first. The cookies of the login and
  `[security] session_cookie` cannot be set. An answer with a cookie gets
  `Cache-Control: private, no-store` unless you give one.
- `status=201` or `202`. Otherwise `success=` says the status, and its headers,
  `Location` and the wrapper work as for a DTO.

## `success=` and `@on_success`

The fixed headers of `success=` stand on every answer that worked, also on a
file (whole, a part or 304) and a redirect. `Created` and `Accepted` are refused
for `File` and `Redirect`, which have statuses of their own. The engine opens a
file after the method has ended, so `@on_success` also hears of a `File` that
then turns out to be missing (404). Check that it is there first when that
matters.

## Words that do not go together

The start stops for: `share=True` with `Reply` or `File`; `once=True` with any of
these (only JSON is stored, so a repeat would lose the cookie or the file);
`etag=True` with `File` or `Redirect`; `success=NoContent()` with a body.

## Who can call such a route

Only an HTTP client. A module cannot: a call by MCP, A2A, GraphQL, gRPC or
`client.call` of `vector2.testing` is a 422 that says so. It is refused when it
is called, not at the start. A route that only returns `Reply`
can be called; a module gets the value without headers and cookies. In a test,
`client.get` gives the status and the body; headers need a served app.

A browser that shows your pages may need `[security] content_security_policy`.
