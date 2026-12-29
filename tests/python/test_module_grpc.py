"""gRPC made from the routes of an app: a call passes the checks of the route.
Needs the module `grpc` installed and VECTOR2_TEST_GRPC set; otherwise it is
skipped. The test client speaks HTTP/1.1, so it sees the status of a refusal and
the messages of an answer, but not the trailers."""

import os

import pytest

if not os.environ.get("VECTOR2_TEST_GRPC"):
    pytest.skip("VECTOR2_TEST_GRPC is not set", allow_module_level=True)

from vector2 import App, Caller, Rate, StartupError, query, unit  # noqa: E402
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
        await call(client, "Limited", "reader")
        assert (await call(client, "Limited", "reader")).headers["grpc-status"] == "8"
        # A method that the app does not have has no path.
        assert (await call(client, "Hidden", "reader")).status == 404


async def test_a_file_that_does_not_fit_stops_the_start(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    (tmp_path / "grpc.proto").write_text(PROTO.replace("optional string value", "optional int64 value"))
    with pytest.raises(StartupError, match="does not fit the app"):
        async with serving(App(Secure, tokens=TOKENS, config=CONFIG)):
            pass
