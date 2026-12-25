"""The edge of the engine: security headers, the client behind a proxy, ETag, health and static files."""

import asyncio
import contextlib
import json
import os
import re
from collections.abc import AsyncIterator
from dataclasses import dataclass

import pytest

from vector2 import App, Caller, Db, Model, NotFound, Rate, Reply, Request, StartupError, command, key, provider, query, stream, unit
from vector2.config.settings import Config
from vector2.core.unit import ClientAddress, raw
from vector2.data.db import open_db
from vector2.testing import TestApp
from vector2.web.health import HealthCheck, HealthRoutes
from vector2.web.static import Static

TOKENS = {"ann": Caller("acme", "ann", ("notes:read",)), "bob": Caller("acme", "bob", ("notes:read",)),
          "eve": Caller("beta", "eve", ())}
TRUSTED = {"proxy": {"trusted": ["127.0.0.0/8", "::1", "10.0.0.0/8"]}}


@dataclass
class Note:
    owner: str


@unit
class Notes:
    @query(path="/mine", allow="notes:read", etag=True)
    def mine(self, caller: Caller) -> Note:
        return Note(caller.user_id)

    @query(path="/ip", public=True)
    def ip(self, client: ClientAddress) -> str:
        return client.ip

    @query(path="/once", public=True, rate=Rate(1, per="minute"))
    def once(self) -> int:
        return 1

    @query(path="/gone", public=True, etag=True)
    def gone(self) -> Note:
        raise NotFound("no note")

    @query(path="/framed", public=True)
    def framed(self) -> Reply:
        return Reply.json({"ok": True}, headers=[("x-frame-options", "SAMEORIGIN")])

    @raw("GET", "/raw", public=True)
    async def plain(self, request: Request) -> Reply:
        return Reply.json({"ok": True})

    @stream(path="/lines", public=True)
    async def lines(self) -> AsyncIterator[Note]:
        yield Note("ann")

    @command(path="/", public=True)
    def add(self) -> int:
        return 1


def headers(reply) -> dict[str, str]:
    def text(value):
        return value.decode("latin-1") if isinstance(value, bytes) else value

    return {text(name).lower(): text(value) for name, value in reply.headers}


@contextlib.asynccontextmanager
async def served(*units, config=None, **options):
    async with TestApp(App(*(units or (Notes,)), tokens=TOKENS, config=config or {}, **options)) as test:
        yield test


async def get(test, path, *extra, token=None):
    sent = [*extra, *([("authorization", f"Bearer {token}")] if token else [])]
    return await test.request("GET", path, headers=sent)


# Security headers


async def test_every_answer_has_the_security_headers():
    async with served() as test:
        for path, status in (("/notes/ip", 200), ("/notes/mine", 401), ("/nothing", 404)):
            reply = await get(test, path)
            found = headers(reply)
            assert reply.status == status
            assert found["x-content-type-options"] == "nosniff", path
            assert found["x-frame-options"] == "DENY"
            assert found["referrer-policy"] == "no-referrer"
            assert "strict-transport-security" not in found  # dev
            assert "content-security-policy" not in found


async def test_the_section_sets_the_headers():
    security = {"hsts_seconds": 600, "hsts_subdomains": True, "content_security_policy": "default-src 'none'"}
    async with served(config={"security": security}) as test:
        found = headers(await get(test, "/nothing"))
        assert found["strict-transport-security"] == "max-age=600; includeSubDomains"
        assert found["content-security-policy"] == "default-src 'none'"
    async with served(config={"security": {"headers": False}}) as test:
        assert "x-frame-options" not in headers(await get(test, "/nothing"))


async def test_tcp_and_quic_answer_alike(tls, folder):
    config = {"server": {"http_tcp": True}, **TRUSTED}
    app = App(Notes, Static(str(folder), path="/assets"), tokens=TOKENS, config=config)
    async with app.serve(**tls.files) as server:
        async def curl(protocol, path, *extra):
            command_ = tls.curl(server.port, path, "-i", *extra)
            command_[command_.index("--http3-only")] = protocol
            process = await asyncio.create_subprocess_exec(*command_, stdout=asyncio.subprocess.PIPE)
            out = (await process.communicate())[0].decode().lower()
            head, _, body = out.partition("\r\n\r\n")
            return head, body

        auth = ("-H", "authorization: Bearer ann")
        for protocol, version in (("--http1.1", "1.1"), ("--http2", "2"), ("--http3-only", "3")):
            for path in ("/notes/ip", "/notes/mine", "/nothing"):
                head, _ = await curl(protocol, path)
                assert head.startswith(f"http/{version}"), (protocol, head)
                assert "x-content-type-options: nosniff" in head, (protocol, path)
                assert head.count("x-frame-options: deny") == 1
            head, _ = await curl(protocol, "/notes/framed")
            assert re.findall(r"x-frame-options: (\S+)", head) == ["sameorigin"], protocol
            head, body = await curl(protocol, "/notes/ip", "-H", "x-forwarded-for: 203.0.113.7")
            assert body.strip() == '"203.0.113.7"', (protocol, body)
            head, _ = await curl(protocol, "/notes/mine", *auth)
            tag = next(line.split(": ", 1)[1].strip() for line in head.splitlines() if line.startswith("etag:"))
            head, body = await curl(protocol, "/notes/mine", *auth, "-H", f"if-none-match: {tag}")
            assert (head.split()[1], body) == ("304", ""), (protocol, head)
            head, body = await curl(protocol, "/assets/a.txt", "-H", "range: bytes=2-4")
            assert (head.split()[1], body) == ("206", "234"), (protocol, head)


# The client behind a proxy


async def test_a_forwarded_header_from_a_stranger_is_ignored():
    for config in ({}, {"proxy": {"trusted": ["10.0.0.0/8"]}}):
        async with served(config=config) as test:
            reply = await get(test, "/notes/ip", ("x-forwarded-for", "1.2.3.4"), ("forwarded", "for=1.2.3.4"))
            assert reply.json == "127.0.0.1"


async def test_the_right_most_untrusted_address_is_the_client():
    async with served(config=TRUSTED) as test:
        async def seen(*lines):
            return (await get(test, "/notes/ip", *lines)).json

        assert await seen(("x-forwarded-for", "6.6.6.6, 203.0.113.7, 10.0.0.2")) == "203.0.113.7"
        assert await seen(("x-forwarded-for", "6.6.6.6"), ("x-forwarded-for", "203.0.113.7")) == "203.0.113.7"
        assert await seen(("x-forwarded-for", "6.6.6.6, junk, 10.0.0.2")) == "10.0.0.2"
        # The proxy writes one header, so the other one is the client's own text.
        assert await seen(("forwarded", "for=6.6.6.6")) == "127.0.0.1"


async def test_a_caller_cannot_get_a_new_rate_by_naming_another_address():
    async with served() as test:
        first = await get(test, "/notes/once", ("x-forwarded-for", "1.1.1.1"))
        second = await get(test, "/notes/once", ("x-forwarded-for", "2.2.2.2"))
        assert (first.status, second.status) == (200, 429)
    async with served(config=TRUSTED) as test:
        calls = [await get(test, "/notes/once", ("x-forwarded-for", ip)) for ip in ("1.1.1.1", "2.2.2.2", "1.1.1.1")]
        assert [reply.status for reply in calls] == [200, 200, 429]


@pytest.mark.parametrize("config, seen", [(TRUSTED, "203.0.113.7"), ({}, "127.0.0.1")])
async def test_a_graphql_call_has_the_same_client(tls, config, seen):
    pytest.importorskip("graphql")
    app = App(Notes, tokens=TOKENS, config={"server": {"http_tcp": True, "graphql": True}, **config})
    async with app.serve(**tls.files) as server:
        line = tls.curl(server.port, "/graphql", "--json", '{"query": "{ Notes_ip }"}',
                        "-H", "x-forwarded-for: 6.6.6.6, 203.0.113.7")
        line[line.index("--http3-only")] = "--http2"
        process = await asyncio.create_subprocess_exec(*line, stdout=asyncio.subprocess.PIPE)
        assert json.loads((await process.communicate())[0]) == {"data": {"Notes_ip": seen}}


@pytest.mark.parametrize("net", ["0.0.0.0/0", "0.0.0.0/00", "::/0", "nonsense", "10.0.0.0/255.0.0.0"])
def test_a_bad_trusted_network_stops_the_start(net):
    with pytest.raises(StartupError, match="proxy"):
        App(Notes, tokens=TOKENS, config={"proxy": {"trusted": [net]}})


async def test_metrics_are_read_only_from_allowed_addresses():
    token = "m" * 32
    config = {**TRUSTED, "metrics": {"enabled": True, "token": token, "allow": ["192.0.2.0/24"]}}
    async with served(config=config) as test:
        assert (await get(test, "/metrics", token=token)).status == 403
        assert (await get(test, "/metrics", ("x-forwarded-for", "192.0.2.9"), token=token)).status == 200
        assert (await get(test, "/metrics", ("x-forwarded-for", "192.0.2.9"))).status == 401


# ETag


async def test_a_matching_tag_gets_304():
    async with served() as test:
        first = await get(test, "/notes/mine", token="ann")
        found = headers(first)
        tag = found["etag"]
        assert found["cache-control"] == "private, no-cache"
        assert "authorization" in found["vary"]
        for sent in (tag, f"W/{tag}", f'"other", {tag}', "*"):
            again = await get(test, "/notes/mine", ("if-none-match", sent), token="ann")
            assert (again.status, again.body) == (304, b""), sent
            assert headers(again)["etag"] == tag
            assert "content-type" not in headers(again)
        assert (await get(test, "/notes/mine", ("if-none-match", '"other"'), token="ann")).status == 200


async def test_a_tag_is_no_way_around_sign_in_or_permissions():
    async with served() as test:
        tag = headers(await get(test, "/notes/mine", token="ann"))["etag"]
        other = await get(test, "/notes/mine", ("if-none-match", tag), token="bob")
        assert (other.status, other.json) == (200, {"owner": "bob"})
        for sent in (tag, "*"):
            assert (await get(test, "/notes/mine", ("if-none-match", sent))).status == 401
            assert (await get(test, "/notes/mine", ("if-none-match", sent), token="eve")).status == 403


async def test_a_failure_is_never_a_304():
    async with served() as test:
        reply = await get(test, "/notes/gone", ("if-none-match", "*"))
        assert (reply.status, "etag" in headers(reply)) == (404, False)


async def test_only_routes_that_ask_are_tagged(folder):
    async with served() as test:
        assert "etag" not in headers(await get(test, "/notes/ip"))
    async with served(config={"etag": {"enabled": True}}) as test:
        assert "etag" in headers(await get(test, "/notes/ip"))
        assert "etag" not in headers(await test.request("POST", "/notes"))
        for path in ("/notes/lines", "/notes/raw"):
            assert "etag" not in headers(await get(test, path)), path
    async with served(Static(str(folder), path="/assets"), config={"etag": {"enabled": True}}) as test:
        found = headers(await get(test, "/assets/app.3f9a2b1c.js"))
        assert "vary" not in found and "public" in found["cache-control"]


def test_etag_needs_a_get_route():
    @unit
    class Search:
        @query(public=True, etag=True)
        def find(self, wanted: Note) -> int:
            return 1

    with pytest.raises(StartupError, match="GET"):
        App(Search)


# Health


class Fine(HealthCheck):
    name = "database"

    async def check(self) -> bool:
        return True


def broken(behave):
    class Broken(HealthCheck):
        name = "secret-store"

        async def check(self) -> bool:
            return await behave()

    return provider(Broken)


async def test_ready_says_only_ok():
    async with served(HealthRoutes, provide=[provider(Fine)]) as test:
        for path in ("/live", "/ready"):
            reply = await get(test, path)
            assert (reply.status, reply.json) == (200, {"ok": True})


async def test_live_and_ready_work_without_any_check():
    async with served(HealthRoutes) as test:
        for path in ("/live", "/ready"):
            assert (await get(test, path)).status == 200


class Row(Model, table="edge_health_rows"):
    id: int = key()


@provider
class DatabaseCheck(HealthCheck):
    name = "database"
    db: Db

    async def check(self) -> bool:
        await self.db.count(Row)
        return True


async def test_a_check_can_ask_the_database(database):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(Row)
    async with served(HealthRoutes, config={"database": database}, provide=[DatabaseCheck]) as test:
        reply = await get(test, "/ready")
        assert (reply.status, reply.json) == (200, {"ok": True})


async def raises():
    raise RuntimeError("password of admin refused at 10.1.2.3")


async def hangs():
    await asyncio.sleep(30)
    return True


async def says_no():
    return False


async def forgets_to_answer():
    return None


@pytest.mark.parametrize("behave", [raises, hangs, says_no, forgets_to_answer])
async def test_a_failing_check_tells_nothing(behave):
    config = {"health": {"timeout": 0.2}}
    async with served(HealthRoutes, provide=[provider(Fine), broken(behave)], config=config) as test:
        reply = await get(test, "/ready")
        assert (reply.status, reply.json) == (503, {"ok": False})
        assert (await get(test, "/live")).status == 200


# Static files


@pytest.fixture
def folder(tmp_path):
    public = tmp_path / "public"
    (public / "css").mkdir(parents=True)
    (public / ".git").mkdir()
    (public / "a.txt").write_bytes(b"0123456789")
    (public / "app.3f9a2b1c.js").write_bytes(b"x" * 200_000)
    (public / ".env").write_text("SECRET")
    (public / ".git" / "config").write_text("SECRET")
    (public / "css" / "site.css").write_text("a{}")
    (tmp_path / "secret.txt").write_text("SECRET")
    if os.name != "nt":
        (public / "out").symlink_to(tmp_path / "secret.txt")
        (public / "up").symlink_to(tmp_path)
        (public / "hidden").symlink_to(public / ".env")
        (public / ".shown").symlink_to(public / "a.txt")
    return public


async def test_static_files_are_served_and_revalidated(folder):
    async with served(Static(str(folder), path="/assets"), config={"compression": {"threshold": 0}}) as test:
        reply = await get(test, "/assets/a.txt", ("accept-encoding", "gzip"))
        found = headers(reply)
        assert (reply.status, reply.body) == (200, b"0123456789")
        assert found["content-type"].startswith("text/plain")
        assert found["cache-control"] == "no-cache"
        again = await get(test, "/assets/a.txt", ("if-none-match", found["etag"]))
        assert (again.status, again.body) == (304, b"")
        big = await get(test, "/assets/app.3f9a2b1c.js")
        assert big.body == b"x" * 200_000
        assert "immutable" in headers(big)["cache-control"]
        assert (await get(test, "/assets/css/site.css")).status == 200
        head = await test.request("HEAD", "/assets/a.txt")
        assert (head.status, head.body, headers(head)["content-length"]) == (200, b"", "10")


@pytest.mark.parametrize("sent, status, body", [
    ("bytes=2-4", 206, b"234"), ("bytes=-3", 206, b"789"), ("bytes=8-999999999999", 206, b"89"),
    ("bytes=0-0,5-6", 200, b"0123456789"), ("bytes=10-", 416, b""), ("lines=1-2", 200, b"0123456789"),
])
async def test_ranges_stay_inside_the_file(folder, sent, status, body):
    async with served(Static(str(folder), path="/assets")) as test:
        reply = await get(test, "/assets/a.txt", ("range", sent))
        assert (reply.status, reply.body) == (status, body)


async def test_a_range_of_an_older_file_gives_the_whole_new_one(folder):
    async with served(Static(str(folder), path="/assets")) as test:
        tag = headers(await get(test, "/assets/a.txt"))["etag"]
        for sent, status in ((tag, 206), ('"older"', 200)):
            reply = await get(test, "/assets/a.txt", ("range", "bytes=2-4"), ("if-range", sent))
            assert (reply.status, reply.body) == (status, b"234" if status == 206 else b"0123456789")


async def test_nothing_outside_the_folder_is_served(folder, tls):
    app = App(Static(str(folder), path="/assets"), config={})
    paths = ["../secret.txt", "%2e%2e/secret.txt", "..%2fsecret.txt", "%2e%2e%2fsecret.txt", "css/../../secret.txt",
             "..%5csecret.txt", "a.txt%00.png", "%2fetc%2fpasswd", "/etc/passwd", ".env", "%2eenv", ".git/config",
             "out", "up/secret.txt", "up/public/a.txt/x", "hidden", ".shown", "css", "", "a.txt::$DATA"]
    async with app.serve(**tls.files) as server:
        for path in paths:
            command_ = tls.curl(server.port, f"/assets/{path}", "-w", "\n%{http_code}", "--path-as-is")
            process = await asyncio.create_subprocess_exec(*command_, stdout=asyncio.subprocess.PIPE)
            body, _, status = (await process.communicate())[0].rpartition(b"\n")
            assert status == b"404" and b"SECRET" not in body and b"root:" not in body, (path, status, body)


def test_a_missing_folder_stops_the_start(tmp_path):
    with pytest.raises(StartupError, match="no folder"):
        Static(str(tmp_path / "nothing"), path="/assets")
