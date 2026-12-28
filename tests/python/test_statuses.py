"""One answer of every kind, over a real server: 2xx, 3xx, 4xx and 5xx, each with
the headers that HTTP asks for (RFC 9110) and one form for all errors."""

import asyncio
import socket
import ssl
from dataclasses import dataclass
from typing import Annotated

import pytest

from vector2 import (
    Accepted, App, Caller, Conflict, Created, DeadlineExceeded, File, Forbidden, Invalid, MaxLen, NoContent, NotFound,
    RateLimited, Rate, Redirect, TooLarge, Unauthorized, Unavailable, command, query, unit,
)
from vector2.errors import Uncertain, VectorError

LIMITS = """
[server]
http_tcp = true
[limits]
request_deadline = 1
max_body_bytes = 2048
[answers]
folders = { docs = "." }
redirects = ["https://pay.example"]
"""


@dataclass
class Task:
    title: Annotated[str, MaxLen(5)]


class Teapot(VectorError):
    status = 418
    code = "E_TEAPOT"


RAISED = {
    "invalid": (Invalid, 422, "E_VALIDATION"), "unauthorized": (Unauthorized, 401, "E_UNAUTHORIZED"),
    "forbidden": (Forbidden, 403, "E_FORBIDDEN"), "missing": (NotFound, 404, "E_NOT_FOUND"),
    "conflict": (Conflict, 409, "E_CONFLICT"), "large": (TooLarge, 413, "E_TOO_LARGE"),
    "limited": (RateLimited, 429, "E_RATE_LIMIT"), "uncertain": (Uncertain, 502, "E_UNCERTAIN"),
    "unavailable": (Unavailable, 503, "E_UNAVAILABLE"), "deadline": (DeadlineExceeded, 504, "E_DEADLINE"),
    "teapot": (Teapot, 418, "E_TEAPOT"),
}


@unit(path="/s")
class Statuses:
    @query(public=True)
    def ok(self) -> Task:
        return Task("a")

    @command(public=True, success=Created())
    def made(self, task: Task) -> Task:
        return task

    @command(public=True, success=Accepted())
    def later(self, task: Task) -> Task:
        return task

    @command(public=True, success=NoContent())
    def gone(self) -> None:
        return None

    @query(public=True)
    def move(self, status: int) -> Redirect:
        return Redirect("/s/ok", status=status)

    @query(public=True)
    def away(self) -> Redirect:
        return Redirect("https://evil.example/x")

    @query(public=True)
    def pay(self) -> Redirect:
        return Redirect("https://pay.example/x")

    @query(public=True)
    def file(self) -> File:
        return File.at("docs", "note.txt")

    @query(public=True)
    def fail(self, kind: str) -> Task:
        raise RAISED[kind][0]("the reason")

    @query(public=True)
    def sign(self) -> Task:
        raise Unauthorized("sign the call", headers={"WWW-Authenticate": 'Signature realm="shop"'})

    @query(public=True)
    def crash(self) -> Task:
        raise KeyError("a secret detail")

    @query(public=True)
    async def slow(self) -> Task:
        await asyncio.sleep(30)
        return Task("late")

    @query(allow="tasks")
    def closed(self) -> Task:
        return Task("a")

    @query(public=True, rate=Rate(1, per="minute"))
    def rare(self) -> Task:
        return Task("a")


def app() -> App:
    tokens = {"ann": Caller("shop", "ann", ("tasks",)), "bob": Caller("shop", "bob", ())}
    return App(Statuses, config=LIMITS, tokens=tokens)


@pytest.fixture
def folder(tmp_path, monkeypatch):
    (tmp_path / "note.txt").write_text("0123456789", encoding="utf-8")
    monkeypatch.chdir(tmp_path)
    return tmp_path


def error_of(reply, status, code):
    """The one form of every error."""
    assert reply.status == status, (reply.status, reply.text)
    assert reply.headers["content-type"].startswith("application/json"), reply.headers
    assert reply.error == code and reply.json["error"]["message"], reply.text
    return reply


async def test_success(serving, folder):
    async with serving(app()) as (client, _):
        assert (await client.call("GET", "/s/ok")).status == 200
        assert (await client.call("POST", "/s/made", {"title": "a"})).status == 201
        assert (await client.call("POST", "/s/later", {"title": "a"})).status == 202
        gone = await client.call("POST", "/s/gone")
        assert (gone.status, gone.body) == (204, b"") and "content-length" not in gone.headers
        head = await client.call("HEAD", "/s/ok")
        assert (head.status, head.body) == (200, b"")
        part = await client.call("GET", "/s/file", headers={"range": "bytes=2-4"})
        assert (part.status, part.body, part.headers["content-range"]) == (206, b"234", "bytes 2-4/10")


async def test_redirects_and_not_modified(serving, folder):
    async with serving(app()) as (client, _):
        for status in (301, 302, 303, 307, 308):
            moved = await client.call("GET", f"/s/move?status={status}")
            assert (moved.status, moved.headers["location"]) == (status, "/s/ok")
        assert (await client.call("GET", "/s/pay")).headers["location"] == "https://pay.example/x"
        for path in ("/s/move?status=200", "/s/move?status=304", "/s/away"):
            wrong = error_of(await client.call("GET", path), 500, "E_INTERNAL")
            assert "location" not in wrong.headers
        tag = (await client.call("GET", "/s/file")).headers["etag"]
        same = await client.call("GET", "/s/file", headers={"if-none-match": tag})
        assert (same.status, same.body, same.headers["etag"]) == (304, b"", tag)


async def test_faults_of_the_client(serving, folder):
    async with serving(app()) as (client, _):
        error_of(await client.call("POST", "/s/made", b"{broken"), 400, "E_BAD_REQUEST")
        wrong = error_of(await client.call("POST", "/s/made", {"title": "too long"}), 422, "E_VALIDATION")
        assert wrong.json["error"]["fields"][0]["field"] == "title", wrong.text
        for headers in ({}, client.bearer("nobody")):
            asked = error_of(await client.call("GET", "/s/closed", headers=headers), 401, "E_UNAUTHORIZED")
            assert asked.headers["www-authenticate"].startswith("Bearer")
        error_of(await client.call("GET", "/s/closed", headers=client.bearer("bob")), 403, "E_FORBIDDEN")
        assert (await client.call("GET", "/s/closed", headers=client.bearer("ann"))).status == 200
        error_of(await client.call("GET", "/nothing"), 404, "E_NOT_FOUND")
        method = error_of(await client.call("DELETE", "/s/ok"), 405, "E_METHOD")
        assert "GET" in method.headers["allow"], method.headers
        error_of(await client.call("POST", "/s/made", b"x" * 4096), 413, "E_TOO_LARGE")
        text = await client.call("POST", "/s/made", b"title=a", {"content-type": "text/plain"})
        error_of(text, 415, "E_MEDIA_TYPE")
        range_ = await client.call("GET", "/s/file", headers={"range": "bytes=50-60"})
        assert (range_.status, range_.headers["content-range"]) == (416, "bytes */10")
        assert (await client.call("GET", "/s/rare")).status == 200
        limited = error_of(await client.call("GET", "/s/rare"), 429, "E_RATE_LIMIT")
        assert int(limited.headers["retry-after"]) >= 1


async def test_every_error_class_and_the_faults_of_the_server(serving, folder):
    async with serving(app()) as (client, _):
        for kind, (_, status, code) in RAISED.items():
            reply = error_of(await client.call("GET", f"/s/fail?kind={kind}"), status, code)
            assert reply.json["error"]["message"] == "the reason", reply.text
            if status == 503:  # a 429 of the app may leave out what it does not know
                assert int(reply.headers["retry-after"]) >= 1, (kind, reply.headers)
            if status == 401:
                assert reply.headers["www-authenticate"] == "Bearer"
        own = error_of(await client.call("GET", "/s/sign"), 401, "E_UNAUTHORIZED")
        assert own.headers["www-authenticate"] == 'Signature realm="shop"'
        crash = error_of(await client.call("GET", "/s/crash"), 500, "E_INTERNAL")
        assert "secret" not in crash.text and crash.headers["x-request-id"]
        error_of(await client.call("GET", "/s/slow"), 504, "E_DEADLINE")
        assert (await client.call("GET", "/s/ok")).status == 200


def raw(port: int, data: bytes) -> bytes:
    """What the server says to bytes that no HTTP library would send."""
    trust = ssl.create_default_context()
    trust.check_hostname, trust.verify_mode = False, ssl.CERT_NONE
    with socket.create_connection(("127.0.0.1", port), 10) as plain, trust.wrap_socket(plain) as link:
        link.sendall(data)
        got = b""
        while part := link.recv(65536):
            got += part
            if b"\r\n\r\n" in got:
                break
    return got


async def test_what_is_no_proper_request(serving, folder):
    host, twice = b"Host: localhost\r\n", b"Content-Length: 1\r\nContent-Length: 2\r\n"
    async with serving(app()) as (client, _):
        for name, data, wanted in [
            ("no http", b"hello\r\n\r\n", {400}),
            ("unknown method", b"BREW /s/ok HTTP/1.1\r\n" + host + b"\r\n", {405, 501}),
            ("two lengths", b"POST /s/made HTTP/1.1\r\n" + host + twice + b"\r\nab", {400}),
            ("huge headers", b"GET /s/ok HTTP/1.1\r\n" + host + b"X-A: " + b"a" * 40000 + b"\r\n\r\n", {431}),
            ("no host", b"GET /s/ok HTTP/1.1\r\n\r\n", {400}),
        ]:
            got = await asyncio.to_thread(raw, client.port, data)
            status = int(got.split(b" ")[1]) if got.startswith(b"HTTP/1.1 ") else None
            assert status in wanted, (name, got[:200])
