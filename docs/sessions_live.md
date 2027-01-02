# Live sessions

A `@session` method talks with one client over a WebSocket or a WebTransport
session. Both are built into the engine: there is no module to add. The app code
is the same for both. WebSocket runs over HTTP/1.1, so it needs the TCP listener
(`[server] http_tcp = true`). WebTransport runs over HTTP/3.

```python
from dataclasses import dataclass

from vector2 import App, Session, session, unit


@dataclass
class Line:
    text: str


@dataclass
class Echo:
    room: str
    text: str


@unit
class Chat:
    @session(public=True)
    async def room(self, session: Session[Line, Echo], room: str) -> None:
        async for line in session:
            await session.send(Echo(room, line.text))


app = App(Chat)
```

The client connects to `wss://host/chat/room?room=blue`.

## The route

A session is a route of the app. `path=`, `public=`, `allow=` and `rate=`, the
guards, the borders of features, path and query values and `vector2 check` work
as for any route. `rate=` counts openings, not messages. It answers only an
upgrade: a plain request gets 426. It is not listed for modules and agents
(`engine.routes/1`), and no module can call it.

The method is an `async def` without `yield`, takes one `Session[In, Out]` and
returns `None`. A provider with `scope="request"` lives as long as the session,
and so does its connection to whatever it holds. As in a `@stream`, no database
transaction is open around the method: each `@db` call has its own.

## Messages

- `In` is a type as of a request body, or a single value. The client sends JSON
  in text frames, which are checked before Python sees them. With `bytes`, it
  sends binary frames. One message waits at most: until the method takes it, the
  engine does not read the socket, so a fast client is slowed down.
- A message that does not fit ends the session with 1007. The reason names the
  field, such as `price: ...`.
- The largest message is `[limits] max_body_bytes` (1009 above it).
- `Out` is checked and encoded like an answer: only its fields go out, also
  when you send a table row. With `bytes`, `send` sends binary frames.
- `await session.send(x)` waits while the client is slow. What waits is limited
  by `[limits] session_send_messages` (64) and `session_send_bytes` (1 MiB).
  After `write_timeout` seconds without room, the session ends with 1013 and
  `send` raises `SessionClosed`. A message larger than `session_send_bytes`
  raises `TooLarge`.

## Flows

`session.follow(flow)` gives a `Flow[T]` or a `@state` flow to the client. The
engine sends each item as one message, and no Python runs for it. The flow ends
with the session, so the method must still be running, usually in
`async for message in session`. A session follows one flow. Its items are written
as the type of the flow, so it must be a flow of `Out`: another one, also of a
class made from `Out`, raises a `TypeError` and the session ends with 1011. The
same holds for a `@stream` that returns a `Flow[T]`, which answers 500.

## The end

| Code | Why |
| --- | --- |
| 1000 | the method returned |
| 1000, 3000 to 4999 | `session.close(code)` |
| 1001 | the app stops, or the client did not answer a ping |
| 1007, 1009 | a message did not fit, or was too large |
| 1011 | the method failed. The client learns nothing more; the log does |
| 1013 | the client is too slow, or its token could not be checked 3 times |
| 4000 + status | an error with a status: 4403 for `Forbidden`, 4404 for `NotFound` |

When the client leaves or the app stops, `async for` ends and `send` raises
`SessionClosed`. The method may let that escape. It has `[limits] drain` seconds
to finish, then it is cancelled. `request_deadline` does not apply.

The engine pings every half `idle_timeout` seconds. Zero turns this off. While a
message waits for the method, no pong can be read, so a method that never reads
does not notice a client that vanished without closing until a write fails.

## Who may open

The same words as on every route. There is no code for the token in the method,
and no first message with a password:

```python
@unit(guards=(OpenHours,))
class Chat:
    rooms: Rooms                               # injected, as everywhere

    @session(allow=ChatCan.JOIN)
    async def room(self, session: Session[Line, Echo], room: str, caller: Caller) -> None:
        await self.rooms.must_be_member(room, caller.user_id)      # raises Forbidden: 4403
        async for line in session:
            await session.send(Echo(room, line.text))
```

Without `public=True` or `allow=`, any signed-in caller may open it. `Caller` is
the person of the token, checked before the method runs.

The client gives its token in one of three ways. The method does not see which:

| Client | How |
| --- | --- |
| A page with the login cookie | nothing to do: the browser sends the cookie |
| A page that holds a token | `new WebSocket(url, ["vector2", "bearer." + token])` |
| A server, a phone, a test | the header `Authorization: Bearer ...` |

A browser cannot set a header for a WebSocket, so the second way puts the token
among the protocols. The engine takes it out before anything else reads the
request, treats it as the header, and answers with `vector2`. A page of a module
that speaks a protocol of its own offers that one instead of `vector2`.

The token is never read from the address, which ends up in logs.

A browser names its page in `Origin`, which must be this server or one of
`[cors] origins`. With a cookie the `Origin` must be there. Without one, a client
that is no browser may leave it out.

Refusals before the upgrade are ordinary answers: 401, 403, 404, 426, 429, 503.
Guards and the row rules of a permission run after the upgrade, so their refusal
is the close code 4403.

The engine asks again every 5 seconds whether the caller may still use the
route. It may keep a yes for up to 5 seconds, and the auth module learns of an
end that another worker made at its own pace (the module `login`: every 5
seconds), so allow 15 seconds.
A token that ended (logout, a switched-off account, or a token that expired)
closes with 4401, a lost permission with 4403. This holds for a public session too,
when it was opened with a valid token. A browser with a short
access token connects again after a 4401, with a fresh one.

## Seats

A session takes a seat of `[limits] max_live` (64), with a share for each tenant
(a quarter) and each caller (a sixteenth). `max_inflight` of a unit and of a
tenant count the opening only.

## WebTransport

A client opens a session with an extended `CONNECT` (`:protocol = webtransport`)
on the path of the session, then opens one bidirectional stream and sends every
message on it. Both ways, a message is 4 bytes of length (big endian) and then
the message. The highest bit of the length says that the message is binary: set
it for `bytes`, leave it clear for text (JSON). The server sends nothing before
the client has opened the stream. Other streams and datagrams are not used.

The close codes above come in `CLOSE_WEBTRANSPORT_SESSION`, and the client may
close with that capsule or by ending its stream. There is no ping: the QUIC
connection is kept alive, and `[limits] idle_timeout` ends it when the client is
gone. One connection carries one session, and no other request after it.

A browser sends no `Authorization` header and no cookie with `new
WebTransport(url)`, so from a browser only a public session opens. `Origin` is
checked as for WebSocket. A module session with `protocols` is WebSocket only.
The seats of `max_live` count for each listener.

## Sessions of modules

A session of a module keeps the path that it is declared with; `path` in the
section of the module moves its routes only. A module serves sessions with `[[sessions]]` in its `module.toml`:

```toml
[[sessions]]
path = "/chat/{room}"
service = "chat.session/1"
allow = "chat.use"          # or public = true
messages = "both"           # "text" (the default), "bytes" or "both"
max_message = 65536         # not over [limits] max_body_bytes
protocols = ["chat.v1"]     # Sec-WebSocket-Protocol
headers = ["x-client"]      # headers that the service gets
```

The handshake, `Origin`, the caller, the seats, pings, limits, close codes and
the recheck of rights are those of `@session` above. With `protocols`, the first
one that the client offers and the module knows is chosen; else the answer is 400.
`messages` says what the client may send; another kind closes with 1007.

The service is called once for each session and runs as long as it, with
`[path values, [[header, value], ...], asker or NULL, session INT, protocol or NULL]`.
Its answer is the close code: nothing is 1000, a number is 1000 or 3000 to 4999,
and an error closes like an error of `@session`.

| Engine service | Arguments and answer |
| --- | --- |
| `engine.session_next/1` | `[session]` to `[BOOL is text, BYTES]`, or NULL when the session is over |
| `engine.session_send/1` | `[session, BOOL is text, BYTES]`. It waits while the client is slow; `E_SESSION_CLOSED` once over, `E_TOO_LARGE` above `session_send_bytes` |
| `engine.session_close/1` | `[session, code]` |

Name them in `uses`. A session number works only for the module that serves it,
and only while its service runs (`E_NOT_FOUND` else). The handle of the asker
ends with the session. A flow as the answer of the service is not supported.
