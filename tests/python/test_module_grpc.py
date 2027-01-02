"""gRPC made from the routes of an app: a call passes the checks of the route.
Needs the module `grpc` installed and VECTOR2_TEST_GRPC set; otherwise it is
skipped. The test client speaks HTTP/1.1, so it sees the status of a refusal and
the messages of an answer, but not the trailers."""

import os
from collections.abc import AsyncIterator
from dataclasses import dataclass

import pytest

if not os.environ.get("VECTOR2_TEST_GRPC"):
    pytest.skip("VECTOR2_TEST_GRPC is not set", allow_module_level=True)

from vector2 import App, Caller, CookieSession, Html, Rate, StartupError, command, query, stream, unit  # noqa: E402
from conftest import TCP  # noqa: E402

CONFIG = TCP + '[modules]\nuse = ["grpc"]\n'
TOKENS = {"reader": Caller("acme", "u1", ("orders.read",)), "other": Caller("globex", "u2", ())}
EMPTY = b"\0\0\0\0\0"


@unit
class Secure:
    @query(allow="orders.read")
    def read(self, caller: Caller) -> str:
        return caller.user_id

    @query(rate=Rate(1, per="minute"))
    def limited(self, caller: Caller) -> str:
        return caller.user_id


PROTO = """syntax = "proto2";
package app;
service Secure {
  rpc Limited(SecureLimitedRequest) returns (SecureLimitedResponse);
  rpc Read(SecureReadRequest) returns (SecureReadResponse);
}
message SecureLimitedRequest {
}
message SecureLimitedResponse {
  optional string value = 1;
}
message SecureReadRequest {
}
message SecureReadResponse {
  optional string value = 1;
}
"""


async def call(client, method, token=None):
    headers = {"content-type": "application/grpc", "te": "trailers"}
    if token:
        headers.update(client.bearer(token))
    return await client.call("POST", f"/app.Secure/{method}", EMPTY, headers)


async def test_a_call_passes_the_checks_of_the_route(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    (tmp_path / "grpc.proto").write_text(PROTO)
    async with serving(App(Secure, tokens=TOKENS, config=CONFIG)) as (client, _):
        allowed = await call(client, "Read", "reader")
        assert allowed.body == b"\0\0\0\0\x04\x0a\x02u1"
        for token, status in [(None, "16"), ("forged", "16"), ("other", "7")]:
            refused = await call(client, "Read", token)
            assert (refused.status, refused.headers["grpc-status"], refused.body) == (200, status, b""), token
            # The class only, never a word of the inside.
            assert refused.headers["grpc-message"] in ("unauthenticated", "permission denied")
        assert (await call(client, "Limited", "reader")).body == b"\0\0\0\0\x04\x0a\x02u1"
        assert (await call(client, "Limited", "reader")).headers["grpc-status"] == "8"
        # A method that the app does not have has no path.
        assert (await call(client, "Hidden", "reader")).status == 404


async def test_a_file_that_does_not_fit_stops_the_start(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    (tmp_path / "grpc.proto").write_text(PROTO.replace("optional string value", "optional int64 value"))
    with pytest.raises(StartupError, match="does not fit the app"):
        async with serving(App(Secure, tokens=TOKENS, config=CONFIG)):
            pass


@dataclass
class Kept:
    seen: int = 0


@unit
class Shown:
    @query(public=True)
    def plain(self) -> int:
        return 1

    @query(public=True)
    def page(self) -> Html:
        return Html("<p>hi</p>")

    @command(public=True)
    def keep(self, kept: CookieSession[Kept]) -> None:
        pass


ONE = """  rpc Plain(ShownPlainRequest) returns (ShownPlainResponse);
"""
BOTH = """  rpc Keep(ShownKeepRequest) returns (ShownKeepResponse);
  rpc Page(ShownPageRequest) returns (ShownPageResponse);
"""
PLAIN = """message ShownPlainRequest {
}
message ShownPlainResponse {
  optional int64 value = 1;
}
"""
UNREACHABLE = """message ShownKeepRequest {
}
message ShownKeepResponse {
  optional bytes value = 1;
}
message ShownPageRequest {
}
message ShownPageResponse {
  optional bytes value = 1;
}
"""


# The second file is one that was written when these routes were still offered.
@pytest.mark.parametrize("rpcs, messages", [(ONE, PLAIN), (BOTH + ONE, UNREACHABLE + PLAIN)], ids=["new", "old"])
async def test_what_only_an_http_client_can_use_has_no_path(serving, tmp_path, monkeypatch, rpcs, messages):
    monkeypatch.chdir(tmp_path)
    proto = 'syntax = "proto2";\npackage app;\nservice Shown {\n' + rpcs + "}\n" + messages
    (tmp_path / "grpc.proto").write_text(proto)
    config = CONFIG + f'[session]\nkey = "{"k" * 32}"\n'
    async with serving(App(Shown, config=config)) as (client, _):
        headers = {"content-type": "application/grpc", "te": "trailers"}
        answered = await client.call("POST", "/app.Shown/Plain", EMPTY, headers)
        assert answered.body == b"\0\0\0\0\x02\x08\x01", answered.headers
        for method in ("Page", "Keep"):
            assert (await client.call("POST", f"/app.Shown/{method}", EMPTY, headers)).status == 404, method


@unit
class Early:
    @query(allow="orders.read")
    def read(self, caller: Caller) -> str:
        return caller.user_id

    @stream(allow="orders.read")
    async def watch(self, caller: Caller) -> AsyncIterator[str]:
        yield caller.user_id

    @query(public=True)
    def open(self) -> int:
        return 1


EARLY = """syntax = "proto2";
package app;
service Early {
  rpc Open(EarlyOpenRequest) returns (EarlyOpenResponse);
  rpc Read(EarlyReadRequest) returns (EarlyReadResponse);
  rpc Watch(EarlyWatchRequest) returns (stream EarlyWatchResponse);
}
message EarlyOpenRequest {
}
message EarlyOpenResponse {
  optional int64 value = 1;
}
message EarlyReadRequest {
}
message EarlyReadResponse {
  optional string value = 1;
}
message EarlyWatchRequest {
}
message EarlyWatchResponse {
  optional bytes value = 1;
}
"""
# Cut off in the middle of a number: no message.
BROKEN = b"\0\0\0\0\x02\xff\xff"


async def test_the_login_is_asked_before_the_message_is_read(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    (tmp_path / "grpc.proto").write_text(EARLY)
    async with serving(App(Early, tokens=TOKENS, config=CONFIG)) as (client, _):
        for method in ("Read", "Watch"):
            for token, status in [(None, "16"), ("forged", "16"), ("other", "7"), ("reader", "3")]:
                headers = {"content-type": "application/grpc", "te": "trailers"}
                if token:
                    headers.update(client.bearer(token))
                refused = await client.call("POST", f"/app.Early/{method}", BROKEN, headers)
                assert refused.headers["grpc-status"] == status, (method, token)
        headers = {"content-type": "application/grpc", "te": "trailers"}
        refused = await client.call("POST", "/app.Early/Open", BROKEN, headers)
        assert refused.headers["grpc-status"] == "3"
