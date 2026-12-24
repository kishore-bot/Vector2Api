"""Protobuf descriptors decode into independent protobuf dynamic messages."""

import builtins
from collections.abc import AsyncIterator
from dataclasses import dataclass
from decimal import Decimal

import pytest

from vector2 import App, Caller, Db, Model, command, key, query, stream, unit
from vector2.api.grpc import grpc_contracts
from vector2.core.errors import StartupError


@dataclass
class Payload:
    prices: list[list[Decimal | None]]
    label: str | None = "private-default"


@dataclass
class Reply:
    saved: bool
    count: int


class Row(Model):
    id: int = key()
    amount: Decimal
    name: str


@unit
class Ledger:
    db: Db

    page = query(Row).where(Row.name == "private-filter").only(Row.amount).page(2, most=5)

    @command(path="/{account}", allow="ledger:write")
    async def save_entry(self, account: int, payload: Payload, note: str | None = None) -> Reply: ...

    @stream
    async def fetch(self) -> AsyncIterator[Reply]:
        yield Reply(True, 2)


@unit
class Health:
    @query(public=True)
    def ping(self) -> None: ...

    @query(public=True)
    def unknown(self) -> int | str:
        return 1


def app(*units):
    return App(
        *units,
        config={"database": {"name": "demo", "user": "demo", "password": "private-password"}},
        tokens={"private-token": Caller("private-tenant")},
    )


def load(bundle):
    pb = pytest.importorskip("google.protobuf.descriptor_pb2")
    from google.protobuf.descriptor_pool import DescriptorPool

    file, = pb.FileDescriptorSet.FromString(bundle.descriptor).file
    pool = DescriptorPool()
    pool.Add(file)
    return pool


def test_proto2_path_query_and_nested_values():
    pytest.importorskip("google.protobuf")
    from google.protobuf.message_factory import GetMessageClass

    contracts = grpc_contracts(app(Health, Ledger))
    pool = load(contracts)
    method = next(method for method in contracts.methods if method.rpc == "/vector2.Ledger/SaveEntry")
    assert method.http_path == "/ledger/{account}"
    assert method.http_method == "POST" and method.has_body and not method.streaming
    assert method.path_names == ["account"] and method.query_names == ["note"]
    request_type = pool.FindMessageTypeByName(method.request_name)
    bundle = GetMessageClass(request_type)
    request = bundle(path_account=0)
    assert request.HasField("path_account") and not request.HasField("query_note")
    request.query_note = ""
    request.path_account = 2**53 + 1
    request.body.prices.items.add()  # A nested empty list.
    next_list = request.body.prices.items.add()
    next_list.items.add(value="12.50")
    next_list.items.add(null=True)
    request.body.label.null = True
    clone = bundle.FromString(request.SerializeToString(deterministic=True))
    assert clone.path_account == 2**53 + 1
    assert clone.HasField("query_note") and clone.query_note == ""
    assert clone.body.HasField("label") and clone.body.label.WhichOneof("kind") == "null"
    assert len(clone.body.prices.items[0].items) == 0
    assert clone.body.prices.items[1].items[0].value == "12.50"
    assert clone.body.prices.items[1].items[1].null is True
    assert not bundle().HasField("body")


def test_native_pages_streams_and_determinism():
    pytest.importorskip("google.protobuf")
    first = grpc_contracts(app(Ledger, Health))
    assert first == grpc_contracts(app(Health, Ledger))
    pool = load(first)
    descriptors = {
        method.name: method
        for unit in ("Health", "Ledger")
        for method in pool.FindServiceByName(f"vector2.{unit}").methods
    }
    assert descriptors["Fetch"].server_streaming and not descriptors["Fetch"].client_streaming
    assert list(descriptors["Fetch"].output_type.fields_by_name["value"].message_type.fields_by_name) == [
        "saved", "count",
    ]
    assert not descriptors["Ping"].output_type.fields
    output = descriptors["Page"].output_type.fields_by_name["value"].message_type
    assert list(output.fields_by_name) == ["rows", "next_cursor"]
    rows = output.fields_by_name["rows"].message_type.fields_by_name["items"].message_type
    assert list(rows.fields_by_name) == ["amount"]
    unknown = descriptors["Unknown"].output_type.fields_by_name["value"].message_type
    assert unknown.full_name == "vector2.VectorJson"
    assert unknown.fields_by_name["json"].type == unknown.fields_by_name["json"].TYPE_BYTES
    assert 'syntax = "proto2";' in first.proto
    assert "returns (stream .vector2." in first.proto
    for private in ("private-token", "private-default", "private-password", "private-filter", "private-tenant"):
        assert private not in first.proto
        assert private.encode() not in first.descriptor


def test_protobuf_is_imported_only_when_invoked(monkeypatch):
    original = builtins.__import__

    def missing(name, *args, **kwargs):
        if name.startswith("google.protobuf"):
            raise ImportError(name)
        return original(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", missing)
    application = App(Health, config={})
    with pytest.raises(StartupError, match=r"\[grpc\]"):
        grpc_contracts(application)
