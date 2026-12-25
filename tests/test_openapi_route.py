"""GET /openapi.json: on in dev, off in uat and release, `[server] openapi` wins.

The engine answers it with the bytes of `vector export openapi`, in the Python host and in
`vector2-server` (see test_native_server.py for the second).
"""

import asyncio
import logging

import pytest

from vector2 import App, Reply, Request, query, raw, unit
from vector2.api import openapi as openapi_module
from vector2.api.openapi import openapi
from vector2.api.export import json_bytes
from vector2.cli.native_build import build_manifest, not_native
from vector2.config.rules import check
from vector2.config.settings import Config, openapi_on
from vector2.core.errors import StartupError

PATH = "/openapi.json"


@unit(path="/items")
class Items:
    @query(public=True)
    def ping(self) -> str:
        return "pong"


@unit(path="/")
class OwnDocument:
    @raw("GET", PATH, public=True)
    def document(self, request: Request) -> Reply:
        return Reply.json({"mine": True})


def server(openapi: bool | None = None) -> dict:
    return {} if openapi is None else {"server": {"openapi": openapi}}


def fixed(app: App) -> list:
    return [operation for operation in app._routes() if operation.fixed is not None]


@pytest.mark.parametrize(("flavor", "setting", "on"), [
    ("dev", None, True), ("uat", None, False), ("release", None, False),
    ("dev", False, False), ("release", True, True), ("uat", True, True),
])
def test_on_in_dev_unless_the_setting_says_otherwise(flavor, setting, on):
    assert openapi_on(Config(server(setting), flavor)) is on


def test_the_route_is_public_fixed_and_not_an_operation(monkeypatch):
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    app = App(Items)
    (route,) = fixed(app)
    assert (route.method, route.path, route.public, route.call) == ("GET", PATH, True, None)
    headers, body = route.fixed
    assert body == json_bytes(openapi(app))
    assert dict(headers)["content-type"] == "application/json"
    # Exports, MCP and `vector docs` read `_operations`: the document does not describe itself.
    assert all(operation.path != PATH for operation in app._operations)
    assert PATH not in openapi(app)["paths"]


@pytest.mark.parametrize("flavor", ["uat", "release"])
def test_off_in_other_flavors(monkeypatch, flavor):
    monkeypatch.setenv("VECTOR_FLAVOR", flavor)
    assert fixed(App(Items)) == []
    assert len(fixed(App(Items, config=server(True)))) == 1


def test_an_app_route_at_the_same_path_is_refused(monkeypatch):
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    with pytest.raises(StartupError, match=r"GET /openapi.json is an app route.*\[server\] openapi = false"):
        App(OwnDocument)
    # With the document off, the app keeps its route.
    assert fixed(App(OwnDocument, config=server(False))) == []
    monkeypatch.setenv("VECTOR_FLAVOR", "release")
    App(OwnDocument)


def test_a_document_that_cannot_be_made_only_turns_the_default_off(monkeypatch, caplog):
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")

    def broken(app):
        raise ValueError("a shape it cannot describe")

    monkeypatch.setattr(openapi_module, "openapi", broken)
    with caplog.at_level(logging.WARNING, logger="vector2"):
        assert fixed(App(Items)) == []
    assert "GET /openapi.json is off" in caplog.text and "a shape it cannot describe" in caplog.text
    with pytest.raises(ValueError, match="cannot describe"):
        App(Items, config=server(True))._routes()


def test_release_warns_when_it_is_turned_on():
    findings = {f.rule: f.level for f in check(Config(server(True), "release"))}
    assert findings["debug.openapi"] == "warning"
    for flavor in ("dev", "uat"):
        assert "debug.openapi" not in {f.rule for f in check(Config(server(True), flavor))}
    assert "debug.openapi" not in {f.rule for f in check(Config({}, "release"))}


def test_the_native_manifest_serves_it_without_a_database(monkeypatch):
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    app = App(Items)
    manifest = build_manifest(app, "app.py")
    (route,) = [route for route in manifest["routes"] if route["fixed"] is not None]
    assert route["path"] == PATH and route["public"] is True and route["reason"] is None
    assert route["fixed"]["body"].encode() == json_bytes(openapi(app))
    assert ["content-type", "application/json"] in route["fixed"]["headers"]
    # Only the Python handler of Items needs Python, and no database is asked for.
    assert not_native(manifest) == ["GET /items/ping (Items.ping): it runs a Python handler"]
    assert manifest["database"] is None
    monkeypatch.setenv("VECTOR_FLAVOR", "release")
    assert all(route["fixed"] is None for route in build_manifest(App(Items), "app.py")["routes"])


# ---- Against the HTTP/3 server ------------------------------------------------------------------


async def call(tls, port, method, path):
    process = await tls.start(port, path, "-i", "-X", method)
    out, _ = await process.communicate()
    head, _, body = out.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").split("\r\n")
    headers = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        headers[name.lower()] = value.strip()
    return int(lines[0].split()[1]), headers, body


def serve(app, tls, main):
    async def run():
        async with asyncio.timeout(60), app.serve(**tls.files) as running:
            await main(running)

    asyncio.run(run())


def test_dev_serves_the_document(tls, monkeypatch):
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    app = App(Items)

    async def main(running):
        status, headers, body = await call(tls, running.port, "GET", PATH + "?anything=1")
        assert status == 200 and body == json_bytes(openapi(app))
        assert headers["content-type"] == "application/json"
        assert headers["x-content-type-options"] == "nosniff"
        assert headers["content-security-policy"] == "default-src 'none'; frame-ancestors 'none'"
        status, _, _ = await call(tls, running.port, "POST", PATH)
        assert status == 405

    serve(app, tls, main)


def test_it_is_not_served_when_off(tls, monkeypatch):
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")

    async def main(running):
        status, _, _ = await call(tls, running.port, "GET", PATH)
        assert status == 404

    serve(App(Items, config=server(False)), tls, main)
