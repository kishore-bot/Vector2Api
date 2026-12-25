"""Independent TLS gRPC client through generated protobuf stubs."""

import asyncio
import importlib
import json
import os
from dataclasses import dataclass
from pathlib import Path

import pytest

from vector2 import App, Caller, Flow, command, query, stream, unit
from vector2.api.grpc import grpc_contracts
from vector2.config.settings import Config
from vector2.core.errors import StartupError


@dataclass
class Change:
    count: int
    note: str | None = None


@dataclass
class Result:
    count: int
    tenant: str


def test_grpc_requires_opt_in_http2_listener():
    assert not Config({}).server.grpc
    with pytest.raises(StartupError, match="http_tcp"):
        Config({"server": {"grpc": True}})


async def test_independent_client_validation_auth_deadline_and_disconnect(tls, tmp_path, monkeypatch):
    grpc = pytest.importorskip("grpc")
    protoc = pytest.importorskip("grpc_tools.protoc")
    stream_closed = asyncio.Event()
    deadline_closed = asyncio.Event()
    writes = []

    @unit(path="/")
    class Inventory:
        @query(allow="stock:read", path="/read/{number}")
        def read(self, number: int, caller: Caller) -> Result:
            return Result(number, caller.tenant)

        @command(allow="stock:write", path="/change")
        async def change(self, update: Change, caller: Caller) -> Result:
            writes.append((update.count, update.note))
            return Result(update.count, caller.tenant)

        @query(public=True, path="/slow")
        async def slow(self) -> int:
            try:
                await asyncio.sleep(60)
            finally:
                deadline_closed.set()
            return 0

        @stream(allow="stock:read", path="/changes")
        async def changes(self, caller: Caller) -> Flow[Result]:
            try:
                yield Result(7, caller.tenant)
                await asyncio.sleep(60)
            finally:
                stream_closed.set()

        @stream(public=True, path="/empty")
        async def empty(self) -> Flow[int]:
            for value in ():
                yield value

    tokens = {"reader": Caller("one", "reader", ("stock:read",)),
              "writer": Caller("two", "writer", ("stock:write",))}
    app = App(Inventory, config={"server": {"http_tcp": True, "grpc": True}}, tokens=tokens)
    proto = tmp_path / "inventory.proto"
    proto.write_text(grpc_contracts(app).proto, encoding="utf-8")
    assert protoc.main(["protoc", f"-I{tmp_path}", f"--python_out={tmp_path}", f"--grpc_python_out={tmp_path}", str(proto)]) == 0
    monkeypatch.syspath_prepend(str(tmp_path))
    generated = importlib.import_module("inventory_pb2")
    stubs = importlib.import_module("inventory_pb2_grpc")
    by_path = {entry.rpc.rsplit("/", 1)[-1]: entry for entry in grpc_contracts(app).methods}

    def input_for(name, **values):
        message = by_path[name].request_name.rsplit(".", 1)[-1]
        return getattr(generated, message)(**values)

    def metadata(name):
        return (("authorization", f"Bearer {name}"),)

    creds = grpc.ssl_channel_credentials(root_certificates=Path(tls.cert).read_bytes())
    async with app.serve(**tls.files) as server:
        async with grpc.aio.secure_channel(f"localhost:{server.port}", creds) as channel:
            client = stubs.InventoryStub(channel)
            read = input_for("Read", path_number=6)
            answer = await client.Read(read, metadata=metadata("reader"), timeout=4)
            assert (answer.value.count, answer.value.tenant) == (6, "one")
            for auth, code in (((), grpc.StatusCode.UNAUTHENTICATED),
                               (metadata("writer"), grpc.StatusCode.PERMISSION_DENIED)):
                with pytest.raises(grpc.aio.AioRpcError) as error:
                    await client.Read(read, metadata=auth, timeout=4)
                assert error.value.code() is code
            # A caller without credentials is refused before its message is read,
            # so a message over the size limit does not change the answer.
            too_big = input_for("Change")
            too_big.body.count = 1
            too_big.body.note.value = "x" * (2 << 20)
            with pytest.raises(grpc.aio.AioRpcError) as error:
                await client.Change(too_big, timeout=4)
            assert error.value.code() is grpc.StatusCode.UNAUTHENTICATED

            payload = input_for("Change")
            payload.body.count = 8
            payload.body.note.value = "fixture"
            assert (await client.Change(payload, metadata=metadata("writer"), timeout=4)).value.tenant == "two"
            assert writes == [(8, "fixture")]
            with pytest.raises(grpc.aio.AioRpcError) as error:
                await client.Change(input_for("Change"), metadata=metadata("writer"), timeout=4)
            assert error.value.code() is grpc.StatusCode.INVALID_ARGUMENT

            with pytest.raises(grpc.aio.AioRpcError) as error:
                await client.Slow(input_for("Slow"), timeout=0.4)
            assert error.value.code() is grpc.StatusCode.DEADLINE_EXCEEDED
            await asyncio.wait_for(deadline_closed.wait(), 3)
            replies = client.Changes(input_for("Changes"), metadata=metadata("reader"), timeout=4)
            assert (await replies.read()).value.count == 7
            replies.cancel()
            await asyncio.wait_for(stream_closed.wait(), 3)
            assert [value async for value in client.Empty(input_for("Empty"), timeout=4)] == []

            reflection = channel.unary_unary("/grpc.reflection.v1.ServerReflection/ServerReflectionInfo")
            with pytest.raises(grpc.aio.AioRpcError) as error:
                await reflection(b"", timeout=4)
            assert error.value.code() is grpc.StatusCode.UNIMPLEMENTED

        if grpcurl := os.environ.get("VECTOR_TEST_GRPCURL"):
            process = await asyncio.create_subprocess_exec(
                grpcurl, "-cacert", tls.cert, "-import-path", str(tmp_path), "-proto", proto.name,
                "-H", "authorization: Bearer reader", "-d", '{"path_number":"9"}',
                f"localhost:{server.port}", "vector2.Inventory/Read", stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.PIPE,
            )
            async with asyncio.timeout(8):
                out, err = await process.communicate()
            assert process.returncode == 0, err.decode()
            assert json.loads(out)["value"] == {"count": "9", "tenant": "one"}
            print("grpcurl decoded the generated Inventory.Read contract over TLS HTTP/2")
