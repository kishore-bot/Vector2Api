"""Test helpers: async tests run in their own asyncio loop, and a small HTTP/1.1
client over TLS (standard library only). HTTP/2 and HTTP/3 are tested elsewhere."""

import asyncio
import atexit
import contextlib
import http.client
import importlib.util
import inspect
import json
import os
import re
import ssl
import subprocess
import sys
from dataclasses import dataclass, field

import pytest


def pytest_pyfunc_call(pyfuncitem):
    """Runs `async def` tests in a fresh loop. pytest has no asyncio of its own."""
    if not inspect.iscoroutinefunction(pyfuncitem.obj):
        return None
    names = pyfuncitem._fixtureinfo.argnames
    kwargs = {name: pyfuncitem.funcargs[name] for name in names}
    factory = asyncio.SelectorEventLoop if sys.platform == "win32" else None
    if os.environ.get("VECTOR_LOOP", "vector2loop").lower() == "vector2loop":
        from vector2._event_loop import Vector2Loop as factory
    asyncio.run(pyfuncitem.obj(**kwargs), loop_factory=factory)
    return True


# The dev flavor makes its own certificate, so the test client does not check it.
_TLS = ssl.create_default_context()
_TLS.check_hostname = False
_TLS.verify_mode = ssl.CERT_NONE


def own_database(name: str) -> tuple[str | None, str | None]:
    """A new PostgreSQL database for one test file of this process, beside the shared
    one, so that files that run side by side do not empty each other's tables. It is
    dropped at the end. Gives its address for `psql` and its lines for `[db]`; None
    without VECTOR2_TEST_DB."""
    shared = os.environ.get("VECTOR2_TEST_DB")
    if not shared:
        return None, None
    name = f"{name}_{os.getpid()}"
    psql = ["psql", shared, "-v", "ON_ERROR_STOP=1", "-qc"]
    subprocess.run([*psql, f"create database {name}"], check=True, capture_output=True)
    atexit.register(subprocess.run, [*psql, f"drop database if exists {name} with (force)"], capture_output=True)
    lines = re.sub(r'(?m)^name = "[^"]*"', f'name = "{name}"', os.environ["VECTOR2_TEST_DB_CONFIG"])
    return re.sub(r"dbname=\S+", f"dbname={name}", shared), lines


# The config of every test. Each test adds its own sections to it.
TCP = "[server]\nhttp_tcp = true\n"


@dataclass
class Reply:
    status: int
    headers: dict
    body: bytes

    @property
    def text(self) -> str:
        return self.body.decode()

    @property
    def json(self):
        return json.loads(self.body)

    @property
    def error(self) -> str:
        """The error code of an answer in the vector shape."""
        return self.json["error"]["code"]


@dataclass
class Client:
    """Blocking client. Tests call it through `await client.call(...)`, which
    runs it in a thread, so the server keeps running in the test's loop."""

    port: int
    timeout: float = 10
    headers: dict = field(default_factory=dict)

    def send(self, method, path, body=None, headers=None) -> Reply:
        conn = http.client.HTTPSConnection("127.0.0.1", self.port, context=_TLS, timeout=self.timeout)
        try:
            sent = {**self.headers, **(headers or {})}
            payload = None
            if body is not None:
                payload = body if isinstance(body, (bytes, str)) else json.dumps(body)
                sent.setdefault("content-type", "application/json")
            conn.request(method, path, payload, sent)
            response = conn.getresponse()
            data = response.read()
            return Reply(response.status, {k.lower(): v for k, v in response.getheaders()}, data)
        finally:
            conn.close()

    async def call(self, method, path, body=None, headers=None) -> Reply:
        return await asyncio.to_thread(self.send, method, path, body, headers)

    def bearer(self, token) -> dict:
        return {"authorization": f"Bearer {token}"}

    def open(self, method, path, body=None, headers=None):
        """Sends a request and returns the connection, without waiting for the answer."""
        conn = http.client.HTTPSConnection("127.0.0.1", self.port, context=_TLS, timeout=self.timeout)
        payload = None if body is None else json.dumps(body)
        conn.request(method, path, payload, {**self.headers, **(headers or {})})
        return conn


class _Create:
    """The one job of `vector2 db create`, as the engine gives it to `_command`."""

    def __init__(self):
        self.left = [("db.command/1", "", ["create"])]

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        assert code == 0, text


def curl_ways() -> dict[str, str]:
    """The versions of HTTP that the curl of this computer speaks: its option and the number
    it names. The one of Windows speaks HTTP/1.1 only, the one of Ubuntu no HTTP/3."""
    able = subprocess.run(["curl", "--version"], capture_output=True, text=True).stdout
    ways = {"--http1.1": ("http", "1.1"), "--http2": ("HTTP2", "2"), "--http3-only": ("HTTP3", "3")}
    return {way: number for way, (word, number) in ways.items() if word in able}


async def make_tables(app, folder):
    """The tables of `app`, made as the command line does it."""
    from vector2 import _loop

    await _loop._command(app, _Create(), str(folder), "dev")


def file_app(folder, config, *units, **options):
    """An app that reads its own `vector.toml` in `folder`, as `vector2.testing` needs it."""
    (folder / "vector.toml").write_text(config, encoding="utf-8")
    (folder / "make_app.py").write_text(
        "from vector2 import App\n\n\ndef make(*units, **options):\n    return App(*units, **options)\n", encoding="utf-8"
    )
    spec = importlib.util.spec_from_file_location(f"make_app_{folder.name}", folder / "make_app.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.make(*units, **options)


@pytest.fixture
def serving():
    """`async with serving(app) as (client, server):` serves the app on a free port.
    The server stops when the block ends."""

    @contextlib.asynccontextmanager
    async def serve(app, **options):
        async with app.serve(port=0, **options) as server:
            yield Client(server.port), server

    return serve
