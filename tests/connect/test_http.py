"""Integration tests for the HTTP wheel, with a local upstream only."""

import asyncio
import json
import secrets
import socket
import ssl
import threading
from dataclasses import dataclass
from http.client import HTTPSConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
import vector2
from vector2 import App, Caller, command, provider, query, unit

if not (Path(vector2.__file__).parent / "http" / "module.toml").is_file():
    pytest.skip("install the HTTP wheel before running these tests", allow_module_level=True)

from vector2.http import Http, Refused  # noqa: E402


@provider
class RatesApi(Http):
    entry = "rates"


@dataclass
class Rates:
    units: int
    currency: str
    note: str | None


@dataclass
class Line:
    id: int
    tags: list[str]
    price: Rates | None = None


@dataclass
class Basket:
    lines: list[Line]
    state: str = "new"


@dataclass
class Order:
    basket: Basket
    note: str | None = None


@unit
class Prices:
    rates: RatesApi

    @query(allow="rates.read")
    async def latest(self, endpoint: str = "latest") -> Rates:
        result = await self.rates.get(f"/{endpoint}", answer=Rates)
        assert isinstance(result, Rates)
        return result

    @query(allow="rates.read")
    async def basket(self) -> Basket:
        return await self.rates.get("/basket", answer=Basket)

    @query(allow="rates.read")
    async def known(self) -> bool:
        try:
            await self.rates.get("/missing", answer=Rates)
        except Refused as error:
            return error.answered != 404
        return True

    @command(allow="rates.read")
    async def order(self) -> Rates:
        order = Order(Basket([Line(7, ["a", "ä"])]))
        return await self.rates.request("POST", "/order", body=order, answer=Rates, idempotency_key="one")

    @command(allow="rates.read")
    async def refresh(self, key: str = "") -> Rates:
        return await self.rates.request("POST", "/refresh", answer=Rates, idempotency_key=key or None)


TOKENS = {"reader": Caller("tenant-a", "user-a", ("rates.read",)), "other": Caller("tenant-b", "user-b")}
VALID = b'{"currency":"USD","note":null,"units":3}'
TLS = ssl.create_default_context()
TLS.check_hostname = False
TLS.verify_mode = ssl.CERT_NONE


class Upstream(ThreadingHTTPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.paths = []
        self.release = threading.Event()
        self.waiting = threading.Event()
        self.secret_marker = secrets.token_urlsafe()
        self.keys = []

    @property
    def base(self):
        return f"http://127.0.0.1:{self.server_port}"


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        self.server.paths.append(self.path)
        if self.path == "/redirect":
            return self.reply(302, b"", f"http://localhost:{self.server.server_port}/latest")
        if self.path == "/relative":
            return self.reply(302, b"", "/latest")
        if self.path == "/retry" and self.server.paths.count("/retry") == 1:
            return self.reply(503, b"")
        if self.path == "/basket":
            line = {"id": 1, "tags": ["x"], "price": {"currency": "USD", "note": None, "units": 3, "new": 1}, "more": {"a": [1]}}
            return self.reply(200, json.dumps({"lines": [line], "unknown": True}).encode())
        if self.path == "/missing":
            return self.reply(404, self.server.secret_marker.encode())
        if self.path == "/slow":
            self.server.waiting.set()
            self.server.release.wait(timeout=3)
        if self.path == "/large":
            return self.reply(200, b"x" * 4096)
        if self.path == "/wrong-json":
            return self.reply(200, b"<html>")
        if self.path == "/wrong-type":
            return self.reply(200, b'{"currency":"USD","note":null,"units":"3"}')
        if self.path == "/secret":
            return self.reply(500, self.server.secret_marker.encode())
        self.reply(200, VALID)

    def do_POST(self):
        self.server.paths.append(self.path)
        self.server.keys.append(self.headers.get("idempotency-key"))
        if self.path == "/order":
            self.server.sent = json.loads(self.rfile.read(int(self.headers["content-length"])))
            return self.reply(200, VALID)
        if self.server.paths.count("/refresh") == 1:
            return self.reply(503, b"")
        self.reply(200, VALID)

    def reply(self, status, body, location=None):
        try:
            self.send_response(status)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(body)))
            if location is not None:
                self.send_header("location", location)
            self.end_headers()
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            # A blocked or timed-out request may already have closed the socket.
            pass

    def log_message(self, *args):
        pass


@pytest.fixture
def upstream():
    with Upstream() as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.release.set()
            server.shutdown()
            thread.join(timeout=5)


def config(base, *, allowed=True, timeout_ms=1000, max_inflight=1, retries=0):
    hosts = '"127.0.0.1"' if allowed else ""
    return f"""
[server]
http_tcp = true
[modules]
use = ["http"]
[http.rates]
base = "{base}"
timeout_ms = {timeout_ms}
max_response_bytes = 128
max_inflight = {max_inflight}
retries = {retries}
max_redirects = 2
allow_private_hosts = [{hosts}]
"""


def request(port, endpoint, token="reader", *, method="GET"):
    conn = HTTPSConnection("127.0.0.1", port, context=TLS, timeout=5)
    try:
        headers = {} if token is None else {"authorization": f"Bearer {token}"}
        conn.request(method, endpoint, headers=headers)
        response = conn.getresponse()
        return response.status, response.read()
    finally:
        conn.close()


def call(settings, endpoint, token="reader", *, method="GET"):
    async def served():
        application = App(Prices, config=settings, tokens=TOKENS)
        async with application.serve(port=0) as server:
            path = f"/prices/latest?endpoint={endpoint}" if method == "GET" else f"/prices/refresh{endpoint}"
            return await asyncio.to_thread(request, server.port, path, token, method=method)

    return asyncio.run(served())


def error(reply, code):
    status, body = reply
    assert status >= 400
    assert json.loads(body)["error"]["code"] == code


def test_named_provider_returns_typed_answer(upstream):
    status, body = call(config(upstream.base), "latest")
    assert status == 200
    assert json.loads(body) == json.loads(VALID)
    assert upstream.paths == ["/latest"]


def path_of(settings, path, method="GET"):
    async def served():
        async with App(Prices, config=settings, tokens=TOKENS).serve(port=0) as server:
            return await asyncio.to_thread(request, server.port, path, method=method)

    return asyncio.run(served())


def test_nested_answers_are_typed_and_extra_fields_are_skipped(upstream):
    settings = config(upstream.base).replace("max_response_bytes = 128", "max_response_bytes = 4096")
    status, body = path_of(settings, "/prices/basket")
    assert status == 200
    line = {"id": 1, "tags": ["x"], "price": {"units": 3, "currency": "USD", "note": None}}
    assert json.loads(body) == {"lines": [line], "state": "new"}


def test_a_class_is_sent_as_json(upstream):
    assert path_of(config(upstream.base), "/prices/order", "POST")[0] == 200
    line = {"id": 7, "tags": ["a", "ä"], "price": None}
    assert upstream.sent == {"basket": {"lines": [line], "state": "new"}, "note": None}


def test_the_app_can_see_the_status_of_a_refusal(upstream):
    assert path_of(config(upstream.base), "/prices/known") == (200, b"false")


def test_route_permissions_are_checked_before_calling_out(upstream):
    settings = config(upstream.base)
    assert call(settings, "latest", None)[0] == 401
    assert call(settings, "latest", "other")[0] == 403
    assert upstream.paths == []


def test_redirect_checks_the_new_address(upstream):
    settings = config(upstream.base)
    assert call(settings, "relative")[0] == 200
    assert upstream.paths == ["/relative", "/latest"]
    error(call(settings, "redirect"), "E_UNAVAILABLE")
    assert upstream.paths == ["/relative", "/latest", "/redirect"]


def test_hostname_resolving_to_loopback_is_refused(upstream):
    base = f"https://localhost:{upstream.server_port}"
    assert "127.0.0.1" in {result[4][0] for result in socket.getaddrinfo("localhost", upstream.server_port)}
    reply = call(config(base, allowed=False), "latest")
    error(reply, "E_UNAVAILABLE")
    assert b"private, loopback or link-local" in reply[1]
    assert upstream.paths == []


@pytest.mark.parametrize("endpoint", ["large", "wrong-json", "wrong-type"])
def test_unusable_answers_are_refused(upstream, endpoint):
    error(call(config(upstream.base), endpoint), "E_UNAVAILABLE")
    assert upstream.paths == [f"/{endpoint}"]


def test_slow_upstream_is_stopped_by_the_profile_deadline(upstream):
    error(call(config(upstream.base, timeout_ms=150), "slow"), "E_UNAVAILABLE")
    assert upstream.waiting.is_set()
    assert not upstream.release.is_set()


def test_parallel_limit_refuses_a_second_call_before_sending_it(upstream):
    async def served():
        app = App(Prices, config=config(upstream.base, timeout_ms=2000), tokens=TOKENS)
        async with app.serve(port=0) as server:
            slow = asyncio.create_task(asyncio.to_thread(request, server.port, "/prices/latest?endpoint=slow"))
            try:
                assert await asyncio.to_thread(upstream.waiting.wait, 1)
                reply = await asyncio.to_thread(request, server.port, "/prices/latest")
                error(reply, "E_UNAVAILABLE")
                assert upstream.paths == ["/slow"]
            finally:
                upstream.release.set()
                assert (await slow)[0] == 200

    asyncio.run(served())


def test_safe_call_retries(upstream):
    assert call(config(upstream.base, retries=1), "retry")[0] == 200
    assert upstream.paths == ["/retry", "/retry"]


@pytest.mark.parametrize("key", [None, "refresh-once"])
def test_write_retries_only_with_an_idempotency_key(upstream, key):
    path = "" if key is None else f"?key={key}"
    reply = call(config(upstream.base, retries=1), path, method="POST")
    if key is None:
        error(reply, "E_UNAVAILABLE")
        assert upstream.keys == [None]
    else:
        assert reply[0] == 200
        assert upstream.keys == [key, key]


def test_upstream_secret_text_does_not_reach_errors_or_logs(upstream, capfd, caplog):
    reply = call(config(upstream.base), "secret")
    error(reply, "E_UNAVAILABLE")
    assert upstream.paths == ["/secret"]
    marker = upstream.secret_marker
    assert marker.encode() not in reply[1]
    assert marker not in caplog.text
    assert all(marker not in stream for stream in capfd.readouterr())
