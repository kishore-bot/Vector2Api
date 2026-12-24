"""The routes that the web settings add, over the real HTTP/3 server: `/metrics`, the inbound
mail webhook, and CORS on error answers (raised errors, 404s, 500s and refused preflights).

Each test starts the app and calls it with curl, as the engine tests do.
"""

import asyncio
import hashlib
import hmac
import json
import re
import time
from dataclasses import dataclass

import pytest

from vector2 import App, Reply, Request, query, raw, unit
from vector2.config.secret import Secret
from vector2.config.vault import Vault
from vector2.core.errors import NotFound, StartupError
from vector2.events.mail import InboundMail
from vector2.web.routes import _bearer_ok, extra_routes
from vector2.web.settings import MetricsSettings, WebSettings
from vector2.core.osfs import selector_loop_factory

TOKEN = "m" * 40
GATEWAY = b"gateway-secret-of-at-least-32-bytes!!"
ORIGIN = "https://app.example"
MAIL_BODY = (
    b"From: Ann <ann@example.com>\r\n"
    b"To: inbox@example.com\r\n"
    b"Subject: Order 42\r\n"
    b"Message-ID: <abc@example.com>\r\n"
    b"Content-Type: text/plain; charset=utf-8\r\n"
    b"\r\n"
    b"Please ship it.\r\n"
)
METRICS_TOML = "[metrics]\nenabled = true\n"
MAIL_TOML = (
    '[mail]\nhost = "smtp.example.com"\nport = 465\ntls = "implicit"\nsender = "noreply@example.com"\n'
)


def project(folder, toml, secrets=None):
    """A project folder with vector.toml and a vault that holds the secrets. Secrets come
    from the vault only, so an App reads them the way a real project does."""
    (folder / "vector.toml").write_text(toml, encoding="utf-8")
    vault = Vault(folder, "dev")
    if secrets:
        vault.init()
        for name, value in secrets.items():
            vault.set(name, value)
    return str(folder / "vector.toml")


async def call(tls, port, method, path, *options):
    """Sends one request and returns (status, headers, body) with lower-case header names."""
    flags = ["-i", "-X", method]
    process = await tls.start(port, path, *flags, *options)
    out, _ = await process.communicate()
    head, _, body = out.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").split("\r\n")
    status = int(lines[0].split()[1])
    headers: dict[str, list[str]] = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        if name:
            headers.setdefault(name.lower(), []).append(value.strip())
    return status, headers, body


def serve(app, tls, main):
    async def run():
        async with asyncio.timeout(60), app.serve(**tls.files) as server:
            await main(server)

    asyncio.run(run(), loop_factory=selector_loop_factory())


def sign(body: bytes, *, stamp: int, secret: bytes = GATEWAY) -> list[str]:
    digest = hmac.new(secret, str(stamp).encode() + b"." + body, hashlib.sha256).hexdigest()
    return ["-H", f"X-Vector-Timestamp: {stamp}", "-H", f"X-Vector-Signature: sha256={digest}"]


@dataclass
class Plain:
    ok: bool


@unit(path="/out")
class Out:
    @query(public=True)
    def plain(self) -> Plain:
        return Plain(True)

    @raw("GET", "/missing", public=True)
    def missing(self, request: Request) -> Reply:
        raise NotFound("no such report")

    @raw("GET", "/boom", public=True)
    def boom(self, request: Request) -> Reply:
        raise RuntimeError("the secret detail must not leak")

    @raw("GET", "/gone", public=True)
    def gone(self, request: Request) -> Reply:
        return Reply.json({"error": {"code": "E_NOT_FOUND", "message": "nothing here"}}, status=404)


@unit(path="/intake")
class Intake:
    publishes = (InboundMail,)

    @query(public=True)
    def ping(self) -> str:
        return "pong"


METRIC_LINE = re.compile(r"# (HELP|TYPE) \S+.*|[a-zA-Z_:][a-zA-Z0-9_:]*(\{[^}]*\})? [-+]?[0-9.]+(e[-+]?\d+)?|[a-zA-Z_:][a-zA-Z0-9_:]*(\{[^}]*\})? [+-]Inf|[a-zA-Z_:][a-zA-Z0-9_:]*(\{[^}]*\})? NaN")


# ---- Without a server ---------------------------------------------------------------------------


def test_the_routes_are_not_added_when_their_sections_are_off():
    web = WebSettings(cors=None, session=None, compression=None, uploads=None, http_client=None,
                      metrics=MetricsSettings())
    assert extra_routes(web, None, stats=dict, events=None, publisher=None, served=[]) == []


@pytest.mark.parametrize("header, ok", [
    ("Bearer " + TOKEN, True),
    ("bearer " + TOKEN, True),
    ("Bearer wrong", False),
    ("Basic " + TOKEN, False),
    (None, False),
    ("", False),
])
def test_the_metrics_bearer_check(header, ok):
    assert _bearer_ok(header, TOKEN.encode()) is ok


def test_metrics_settings_need_a_long_token_when_on():
    from vector2.web.settings import read_web

    class FakeConfig:
        flavor = "dev"
        sections = {"metrics"}

        def read(self, name, cls):
            return cls(enabled=True, token=Secret("short"))

        def raw(self, name):
            return {}

    with pytest.raises(StartupError):
        read_web(FakeConfig())


# ---- Against the HTTP/3 server ------------------------------------------------------------------


def test_metrics_is_not_served_by_default(tls):
    async def main(server):
        status, _, _ = await call(tls, server.port, "GET", "/metrics")
        assert status == 404

    serve(App(Out, tokens={}), tls, main)


def test_metrics_refuses_a_missing_or_wrong_token(tls, tmp_path):
    settings = project(tmp_path, METRICS_TOML, {"metrics.token": TOKEN})

    async def main(server):
        status, headers, body = await call(tls, server.port, "GET", "/metrics")
        assert status == 401 and headers["www-authenticate"] == ["Bearer"]
        assert json.loads(body)["error"]["code"] == "E_UNAUTHORIZED"
        status, _, _ = await call(tls, server.port, "GET", "/metrics", "-H", "Authorization: Bearer nope")
        assert status == 401

    serve(App(Out, tokens={}, config=settings), tls, main)


def test_metrics_with_the_token_returns_prometheus_text(tls, tmp_path):
    settings = project(tmp_path, METRICS_TOML, {"metrics.token": TOKEN})

    async def main(server):
        await call(tls, server.port, "GET", "/out/plain")
        status, headers, body = await call(
            tls, server.port, "GET", "/metrics", "-H", f"Authorization: Bearer {TOKEN}")
        assert status == 200
        assert headers["content-type"] == ["text/plain; version=0.0.4; charset=utf-8"]
        lines = body.decode("utf-8").splitlines()
        assert lines and all(METRIC_LINE.fullmatch(line) for line in lines), lines
        assert "# TYPE vector_requests_served_total counter" in lines
        served = next(line for line in lines if line.startswith("vector_requests_served_total "))
        assert int(served.split()[1]) >= 1

    serve(App(Out, tokens={}, config=settings), tls, main)


def test_inbound_mail_refuses_a_bad_or_missing_signature(tls, tmp_path):
    body_file = tmp_path / "mail.eml"
    body_file.write_bytes(MAIL_BODY)
    settings = project(tmp_path, MAIL_TOML, {"mail.inbound_secret": GATEWAY.decode()})

    async def main(server):
        stamp = int(time.time())
        bad = await call(tls, server.port, "POST", "/mail/inbound", "--data-binary", f"@{body_file}",
                         *sign(MAIL_BODY, stamp=stamp, secret=b"x" * 40))
        assert bad[0] == 403
        assert json.loads(bad[2])["error"]["code"] == "E_FORBIDDEN"
        missing = await call(tls, server.port, "POST", "/mail/inbound", "--data-binary", f"@{body_file}")
        assert missing[0] == 403
        stale = await call(tls, server.port, "POST", "/mail/inbound", "--data-binary", f"@{body_file}",
                           *sign(MAIL_BODY, stamp=stamp - 3600))
        assert stale[0] == 403

    serve(App(Intake, tokens={}, config=settings), tls, main)


def test_inbound_mail_accepts_a_good_signature(tls, tmp_path):
    body_file = tmp_path / "mail.eml"
    body_file.write_bytes(MAIL_BODY)
    settings = project(tmp_path, MAIL_TOML, {"mail.inbound_secret": GATEWAY.decode()})

    async def main(server):
        status, _, body = await call(tls, server.port, "POST", "/mail/inbound", "--data-binary", f"@{body_file}",
                                     *sign(MAIL_BODY, stamp=int(time.time())))
        assert status == 202, body
        assert json.loads(body)["id"]

    serve(App(Intake, tokens={}, config=settings), tls, main)


def test_inbound_mail_route_is_off_without_a_secret(tls, tmp_path):
    settings = project(tmp_path, MAIL_TOML)

    async def main(server):
        status, _, _ = await call(tls, server.port, "POST", "/mail/inbound")
        assert status == 404

    serve(App(Intake, tokens={}, config=settings), tls, main)


def test_cors_is_on_a_raised_error_and_a_500(tls):
    settings = {"cors": {"origins": [ORIGIN]}}

    async def main(server):
        status, headers, body = await call(tls, server.port, "GET", "/out/missing", "-H", f"Origin: {ORIGIN}")
        assert status == 404
        assert headers["access-control-allow-origin"] == [ORIGIN]
        assert json.loads(body)["error"]["code"] == "E_NOT_FOUND"
        status, headers, body = await call(tls, server.port, "GET", "/out/boom", "-H", f"Origin: {ORIGIN}")
        assert status == 500
        assert headers["access-control-allow-origin"] == [ORIGIN]
        assert json.loads(body) == {"error": {"code": "E_INTERNAL", "message": "internal error"}}
        status, headers, _ = await call(tls, server.port, "GET", "/out/gone", "-H", f"Origin: {ORIGIN}")
        assert status == 404 and headers["access-control-allow-origin"] == [ORIGIN]

    serve(App(Out, tokens={}, config=settings), tls, main)


def test_cors_is_not_added_for_an_origin_that_is_not_listed(tls):
    settings = {"cors": {"origins": [ORIGIN]}}

    async def main(server):
        status, headers, _ = await call(tls, server.port, "GET", "/out/missing", "-H", "Origin: https://evil.example")
        assert status == 404
        assert "access-control-allow-origin" not in headers

    serve(App(Out, tokens={}, config=settings), tls, main)


def test_a_refused_preflight_is_403_and_only_an_allowed_origin_gets_cors(tls):
    settings = {"cors": {"origins": [ORIGIN], "methods": ["GET"]}}

    async def main(server):
        status, headers, body = await call(
            tls, server.port, "OPTIONS", "/out/plain",
            "-H", f"Origin: {ORIGIN}", "-H", "Access-Control-Request-Method: DELETE")
        assert status == 403
        assert headers["access-control-allow-origin"] == [ORIGIN]
        assert json.loads(body)["error"]["code"] == "E_FORBIDDEN"
        status, headers, _ = await call(
            tls, server.port, "OPTIONS", "/out/plain",
            "-H", "Origin: https://evil.example", "-H", "Access-Control-Request-Method: GET")
        assert status == 403 and "access-control-allow-origin" not in headers

    serve(App(Out, tokens={}, config=settings), tls, main)
