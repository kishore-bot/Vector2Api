"""A paid route reached by other ways (MCP, gRPC, A2A), and what a client gets before the
money moved. SQLite and a facilitator of our own. Needs the modules of the ways installed and
VECTOR2_TEST_PAYMENTS set; otherwise it is skipped."""

import asyncio
import json
import os
import threading
from dataclasses import dataclass
from http.server import ThreadingHTTPServer

import pytest

if not os.environ.get("VECTOR2_TEST_PAYMENTS"):
    pytest.skip("VECTOR2_TEST_PAYMENTS is not set", allow_module_level=True)

from vector2 import App, Caller, Header, Reply, SetCookie, _loop, command, payments, query, unit  # noqa: E402
from conftest import TCP  # noqa: E402
from test_security_payments import ASSET, PAY_TO, Facilitator, Migrate, payment  # noqa: E402

TOKENS = {"ann": Caller("acme", "ann", ("use",))}
RUNS: list[str] = []
PROTO = """syntax = "proto2";
package app;
service Shop {
  rpc Free(ShopFreeRequest) returns (ShopFreeResponse);
  rpc Bought(ShopBoughtRequest) returns (ShopBoughtResponse);
  rpc Look(ShopLookRequest) returns (ShopLookResponse);
  rpc Shared(ShopSharedRequest) returns (ShopSharedResponse);
}
message ShopFreeRequest {
}
message ShopFreeResponse {
  optional string value = 1;
}
message ShopBoughtRequest {
}
message ShopBoughtResponse {
  optional string value = 1;
}
message ShopLookRequest {
}
message ShopLookResponse {
  optional string value = 1;
}
message ShopSharedRequest {
}
message ShopSharedResponse {
  optional string value = 1;
}
"""


@unit
class Shop:
    @query(allow="use")
    def free(self) -> str:
        return "free"

    @payments.paid("0.01")
    @query(allow="use")
    async def look(self) -> str:
        RUNS.append("look")
        return "the goods"

    @payments.paid("0.01")
    @query(allow="use", share=True)
    async def shared(self) -> str:
        RUNS.append("shared")
        await asyncio.sleep(0.3)
        return "the goods"

    @payments.paid("0.01")
    @command(allow="use")
    async def bought(self) -> Reply[str]:
        RUNS.append("bought")
        return Reply("the goods", headers=[Header("X-Goods", "the goods")], cookies=[SetCookie("goods", "goods")])


async def test_no_way_and_no_early_answer_gives_the_goods_unpaid(serving, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    (tmp_path / "grpc.proto").write_text(PROTO)
    net = ThreadingHTTPServer(("127.0.0.1", 0), Facilitator)
    threading.Thread(target=net.serve_forever, daemon=True).start()
    config = (
        f'{TCP}[modules]\nuse = ["db", "sqlite", "payments", "mcp", "grpc", "ai", "agents", "a2a"]\n'
        f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/paid.db"\n'
        f'[payments]\nnetwork = "eip155:84532"\nasset = "{ASSET}"\npay_to = "{PAY_TO}"\ntoken_name = "T"\n'
        f'token_version = "1"\ntimeout = 2\nfacilitator = "http://127.0.0.1:{net.server_port}"\n'
        '[mcp]\ntools = ["Shop.look", "Shop.shared"]\nwrites = ["Shop.bought"]\n'
        '[ai]\nprovider = "openai"\nmodel = "fake"\nbase_url = "http://127.0.0.1:9/v1"\n'
        '[a2a]\nurl = "https://shop.example/a2a"\nname = "Shop"\ndescription = "Goods."\n'
        'routes = ["Shop.free", "Shop.look", "Shop.shared"]\nwrites = ["Shop.bought"]\npermission = "use"\n'
    )
    Facilitator.answers, Facilitator.asked = {}, []
    RUNS.clear()
    try:
        app = App(Shop, tokens=TOKENS, config=config)
        await _loop._command(app, Migrate(), str(tmp_path), "dev")
        async with serving(app) as (client, _):
            bearer = client.bearer("ann")
            # The ways work: a free route answers through them.
            part = {"data": {"operation": "Shop.free", "arguments": {}}}
            send = {"jsonrpc": "2.0", "id": 1, "method": "SendMessage",
                    "params": {"message": {"messageId": "m", "role": "ROLE_USER", "parts": [part]}}}
            reply = await client.call("POST", "/a2a", send, {**bearer, "a2a-version": "1.0"})
            assert b"free" in reply.body, reply.body
            grpc = {**bearer, "content-type": "application/grpc", "te": "trailers"}
            reply = await client.call("POST", "/app.Shop/Free", b"\0\0\0\0\0", grpc)
            assert b"free" in reply.body, reply.headers
            for name in ["Shop.look", "Shop.shared", "Shop.bought"]:
                call = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name}}
                mcp = {**bearer, "accept": "application/json, text/event-stream", "mcp-protocol-version": "2025-11-25"}
                reply = await client.call("POST", "/mcp", call, mcp)
                assert reply.status in (200, 402) and b"goods" not in reply.body, ("mcp", name, reply.status, reply.body)
                part = {"data": {"operation": name, "arguments": {}}}
                send = {"jsonrpc": "2.0", "id": 1, "method": "SendMessage",
                        "params": {"message": {"messageId": "m", "role": "ROLE_USER", "parts": [part]}}}
                reply = await client.call("POST", "/a2a", send, {**bearer, "a2a-version": "1.0"})
                assert reply.status == 200 and b"goods" not in reply.body, ("a2a", name, reply.status, reply.body)
            for method in ["Look", "Shared", "Bought"]:
                grpc = {**bearer, "content-type": "application/grpc", "te": "trailers"}
                reply = await client.call("POST", f"/app.Shop/{method}", b"\0\0\0\0\0", grpc)
                assert b"goods" not in reply.body and reply.headers.get("grpc-status") != "0", (method, reply.headers)
            assert RUNS == []

            async def pay(path, method, nonce, **headers):
                sent = {**bearer, "payment-signature": payment(nonce), **headers}
                return await client.call(method, path, None, sent)

            # The method ran, the facilitator then says no: nothing of the answer leaves.
            refusal = json.dumps({"success": False, "errorReason": "insufficient_funds"}).encode()
            Facilitator.answers = {"settle": (200, {}, refusal)}
            reply = await pay("/shop/bought", "POST", 1)
            assert RUNS == ["bought"] and reply.status == 402, (reply.status, reply.body)
            assert b"the goods" not in reply.body, reply.body
            assert not {"x-goods", "set-cookie", "payment-response"} & set(reply.headers), reply.headers
            reply = await pay("/shop/bought", "POST", 1)
            assert reply.status in (402, 409) and b"the goods" not in reply.body

            # A shared read is paid by each client that gets it.
            Facilitator.answers, Facilitator.asked = {}, []
            RUNS.clear()
            replies = await asyncio.gather(*(pay("/shop/shared", "GET", number) for number in range(10, 14)))
            unpaid = await client.call("GET", "/shop/shared", None, bearer)
            assert [r.status for r in replies] == [200] * 4 and Facilitator.asked.count("settle") == 4
            assert unpaid.status == 402 and b"the goods" not in unpaid.body.replace(b"accepts", b"")
    finally:
        net.shutdown()
        net.server_close()
