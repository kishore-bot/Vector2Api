# Debugger

`vector2 dev --debug` opens a port for a debugger. Set a breakpoint, send a
request, and look at the values. It works with every debugger that speaks
debugpy: VS Code, Visual Studio and others.

```
uv pip install debugpy
vector2 dev --debug
```

```
debugger  waiting on 127.0.0.1:5678 (this computer only)
debugger  request_deadline and slow_step are off while you debug
ready  https://127.0.0.1:8443 in 0.31 s
debugger  connected
```

| Option | What it does |
| --- | --- |
| `--debug` | port 5678 |
| `--debug 5700`, `--debug=5700` | another port |
| `--debug-wait` | stops before the app is loaded until a debugger is there, for a fault at the start |

## VS Code

With the extension Vector2API: press **F5**, or click **Debug** above a route. It
starts the app, attaches, and attaches again after a save. You install nothing more.

Without it: put this in `.vscode/launch.json`, start `vector2 dev --debug` in a
terminal, and press F5:

```json
{
  "version": "0.2.0",
  "configurations": [
    {
      "name": "Vector2API",
      "type": "debugpy",
      "request": "attach",
      "connect": {"host": "127.0.0.1", "port": 5678}
    }
  ]
}
```

## Secrets on the screen

A debugger shows every value it is asked for, also in a screen share. Type a
password, token or key as `Secret`, not `str`: a field of the body, of a class with
`@settings` or a local variable of that type shows no text, only `reveal()` gives
it. A plain string is shown as it is.

```python
from dataclasses import dataclass

from vector2 import Secret


@dataclass
class Login:
    name: str
    password: Secret
```

## The way of a request

Vector Studio shows below the status of an answer what the request passed:
route, login, permission, limits, input, guard and handler. Each step has `ok`
or `refused` (`failed` for the handler), a few words and its time in
milliseconds. When a check refused the request, it says that the handler was not
reached: a breakpoint in it would not stop.

It is shown only with `vector2 dev`, for a call from this computer. It never
holds tokens, secrets or bodies.

When the call failed in the handler, **Debug again** does what **Debug** above
the route does, and sends the same call once more as soon as the debugger is
there. The handler runs again, so a call that changes data may change it again.
If the debugger is not there within a minute, or you press Send, choose another
route, or run, stop or restart the app, nothing is sent: press Send yourself. You also press Send yourself when you had
disconnected the debugger from the running app: **Debug again** attaches it again.

## What is different while you debug

- A request may take as long as you look at it: `request_deadline` and the
  warning for slow code (`slow_step`) are off. Other limits stay. A transaction
  that is held open for long can still be ended by the database.
- While the app is held at a breakpoint in an `async def`, it answers nobody else.
- A route whose body only hands on (`return await self.orders.one(id)`) is usually
  answered without Python. Now it runs in Python, so a breakpoint in it stops.
  The start names these routes.
- Every save starts a fresh process on the same port. The debugger is cut off:
  attach it again. With a mistake in the code the old version stays, and so does
  the debugger.

The body of a `@db` function is never run: it is read once at the start and becomes
SQL. A breakpoint there stops at the start (with `--debug-wait`) or never. Look at
the SQL instead: [database.md](database.md).

A process that the app starts is not debugged.

**The debugger does not attach any more:** when an editor crashed and another connects at
once, `debugpy` can stop listening ([its issue 2104](https://github.com/microsoft/debugpy/issues/2104)).
Save any file of the app: that starts a fresh process, and attaching works again.

## Who can reach it

Whoever reaches the port can run any code in the app. So it is on 127.0.0.1 only,
also with `--host`, and `vector2 run --debug` is refused in every flavor. Every
program on this computer can reach it: do not use it on a computer that you share.

In a split app each service has a port of its own: 5678, 5679, and so on, in the
order of the services.
