"""The process of the app in `vector2 test --fuzz`. It only calls: the input, the
judging and every safety rule are in Rust, in the parent and in the module."""

import asyncio
import importlib
import inspect
import json
import os
import pathlib
import sys

from vector2.testing._client import Client, caller


def app_of(target: str):
    """The app, or the function that makes it, of `file.py[:name]` or
    `package.module[:name]`. Without a name the one App of the module."""
    source, _, name = target.partition(":")
    if source.endswith(".py"):
        path = pathlib.Path(source).resolve()
        if not path.is_file():
            raise ValueError(f"{source} is not a file. Name your app with --app file.py:name")
        sys.path.insert(0, str(path.parent))
        source = path.stem
    else:
        sys.path.insert(0, os.getcwd())
    module = importlib.import_module(source)
    if name:
        return getattr(module, name)
    from vector2 import App

    found = list({id(one): one for one in vars(module).values() if isinstance(one, App)}.values())
    if len(found) != 1:
        raise ValueError(f"{target} names no single App. Write --app file.py:name")
    return found[0]


def sessions(app) -> list[str]:
    """The handlers that talk over a WebSocket. The engine lists no route for them."""
    found = []
    for unit in app._units():
        kind = unit if isinstance(unit, type) else type(unit)
        for name, member in inspect.getmembers_static(kind):
            if getattr(getattr(member, "__vector_operation__", None), "session", False):
                found.append(f"{kind.__name__}.{name}")
    return found


async def serve(target: str, say, calls):
    app = app_of(target)
    async with Client(app) as client:
        listed = await client._send("testing.fuzz_routes/1", (), None)
        say({"ready": {**listed.json, "sessions": sessions(client.app)}})
        loop = asyncio.get_running_loop()
        while line := await loop.run_in_executor(None, calls.readline):
            asked = json.loads(line)
            allow = asked["permissions"]
            who = None if allow is None else caller("fuzz", tenant="fuzz", allow=allow)
            values = (asked["number"], asked["input"].encode())
            try:
                answer = await client._send("testing.fuzz_run/1", values, who)
            except Exception as error:
                say({"fail": str(error)})
            else:
                say({"status": answer.status, "body": answer.body.decode(errors="replace")})


def main():
    # The messages keep the real input and output; what the app prints goes to
    # the error output, and the app reads nothing.
    answers = os.fdopen(os.dup(1), "w", encoding="utf-8")
    calls = os.fdopen(os.dup(0), encoding="utf-8")
    os.dup2(2, 1)
    with open(os.devnull, "rb") as nothing:
        os.dup2(nothing.fileno(), 0)

    def say(message):
        answers.write(json.dumps(message) + "\n")
        answers.flush()

    started = False

    def told(message):
        nonlocal started
        started = True
        say(message)

    try:
        factory = asyncio.SelectorEventLoop if sys.platform == "win32" else None
        asyncio.run(serve(sys.argv[1], told, calls), loop_factory=factory)
    except Exception as error:
        if not started:
            say({"fail": f"{type(error).__name__}: {error}"})
        raise


if __name__ == "__main__":
    main()
