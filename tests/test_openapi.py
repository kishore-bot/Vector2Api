"""OpenAPI describes the wire contract without serving requests."""

import json
from collections.abc import AsyncIterator
from dataclasses import dataclass, field
from decimal import Decimal
from enum import StrEnum
from typing import Annotated

from vector2 import App, Caller, Db, Flow, Limits, MaxLen, Model, Range, Secret, command, key, query, stream, unit
from vector2.api.openapi import _answer, openapi


class Status(StrEnum):
    OPEN = "open"
    CLOSED = "closed"


def private_default():
    raise AssertionError("Export must not call application factories.")


@dataclass
class Change:
    price: Decimal
    status: Status | None
    codes: Annotated[list[Annotated[int, Range(1, 9)]], MaxLen(3)]
    password: Secret
    note: Annotated[str, MaxLen(40)] = "private-note"
    generated: str = field(default_factory=private_default)


@dataclass
class Item:
    number: Annotated[int, Range(1, 9)]
    total: Decimal
    active: bool = field(init=False, default=True)


class Row(Model):
    id: int = key()
    name: str
    amount: Decimal


@unit
class Items:
    db: Db

    page = query(Row, public=True).where(Row.name == "private-row-value").filter(Row.amount).only(
        Row.name, Row.amount
    ).page(2, most=5)

    @query(path="/{id}", public=True)
    def get(self, id: int, search: str | None = "private-query-default") -> Item:
        """The fixture contains private-docstring text."""

    @command(path="/{item}", allow="items:write", idempotent=True)
    async def save(self, item: int, change: Change) -> None: ...

    @stream(path="/changes", allow="items:read")
    async def changes(self) -> AsyncIterator[Item]:
        yield Item(1, Decimal("1"))

    @stream(path="/generic", public=True)
    def generic(self) -> Flow[Item]: ...

    @stream(path="/untyped", public=True)
    async def untyped(self) -> AsyncIterator[None]:
        yield None


@unit
class Health:
    @query(public=True)
    def state(self) -> bool:
        return True


def app(*units):
    return App(*units, config={"database": {"name": "demo", "user": "demo", "password": "private-db-password"}},
               limits=Limits(max_body_bytes=512),
               tokens={"private-token": Caller("private-tenant")})


def test_canonical_paths_auth_parameters_and_body():
    document = openapi(app(Items, Health))
    assert document["openapi"] == "3.1.0"
    assert document["components"]["securitySchemes"]["bearerAuth"] == {"type": "http", "scheme": "bearer"}
    assert "/items/{item}" not in document["paths"]
    path = document["paths"]["/items/{id}"]
    read, write = path["get"], path["post"]
    assert read["security"] == []
    assert write["security"] == [{"bearerAuth": []}]
    assert write["x-vector-permission"] == "items:write"
    assert [r["name"] for r in read["parameters"]] == ["id", "search"]
    search = read["parameters"][1]
    assert search["required"] is False and search["schema"]["type"] == "string"
    assert [r["name"] for r in write["parameters"]] == ["id", "Idempotency-Key"]
    assert write["parameters"][0]["required"] is True
    assert write["parameters"][1]["required"] is False
    assert write["responses"]["422"]["x-vector-error-codes"] == ["E_IDEMPOTENCY_KEY"]
    assert {"400", "401", "403", "413", "415", "429", "503", "504"} <= set(write["responses"])
    assert document["x-vector-limits"]["bodyBytes"] == 512

    body = write["requestBody"]
    assert body["required"] is True
    schema = body["content"]["application/json"]["schema"]
    assert schema["additionalProperties"] is False
    assert schema["required"] == ["price", "status", "codes", "password"]
    props = schema["properties"]
    assert props["price"]["type"] == "string" and "pattern" in props["price"]
    assert props["status"]["anyOf"] == [{"enum": ["closed", "open"], "type": "string"}, {"type": "null"}]
    assert props["codes"]["maxItems"] == 3
    assert props["codes"]["items"] == {"type": "integer", "minimum": 1, "maximum": 9}
    assert props["password"]["writeOnly"] is True
    assert props["note"]["x-vector-max-bytes"] == 160


def test_unary_native_and_stream_responses():
    paths = openapi(app(Health, Items))["paths"]
    item = paths["/items/{id}"]["get"]["responses"]["200"]["content"]["application/json"]["schema"]
    assert item["properties"]["number"] == {"type": "integer"}
    assert item["required"] == ["number", "total", "active"]
    response = paths["/items/{id}"]["post"]["responses"]["200"]["content"]["application/json"]
    assert response["schema"] == {"type": "null"}
    page = paths["/items/page"]["get"]
    assert [parameter["name"] for parameter in page["parameters"]] == ["limit", "cursor", "amount"]
    page = page["responses"]["200"]["content"]["application/json"]["schema"]
    assert page["required"] == ["rows", "next_cursor"]
    assert page["properties"]["next_cursor"] == {"type": ["string", "null"]}
    rows = page["properties"]["rows"]
    assert rows["maxItems"] == 5
    assert rows["items"]["properties"] == {"name": {"type": "string"}, "amount": {"type": "string"}}
    changes = paths["/items/changes"]["get"]["responses"]["200"]["content"]
    assert set(changes) == {"application/x-ndjson", "text/event-stream"}
    assert changes["application/x-ndjson"]["x-vector-item-schema"] == item
    assert changes["text/event-stream"]["x-vector-item-schema"] == item
    assert changes["text/event-stream"]["x-vector-frame-bytes"] == 65536
    generic = paths["/items/generic"]["get"]["responses"]["200"]["content"]["text/event-stream"]
    assert generic["x-vector-item-schema"] == item
    # No route may answer a dict or leave the type out, so these two schemas are asked for directly.
    assert _answer(dict[str, int], "generic") == {"type": "object", "additionalProperties": {"type": "integer"}}
    untyped = paths["/items/untyped"]["get"]["responses"]["200"]["content"]["text/event-stream"]
    assert untyped["x-vector-item-schema"] == {}


def test_deterministic_and_private():
    first = json.dumps(openapi(app(Items, Health)), allow_nan=False)
    second = json.dumps(openapi(app(Health, Items)), allow_nan=False)
    assert first == second
    assert "private-" not in first
    assert '"default":' in first  # The generic OpenAPI response, never a runtime value.
    assert set(json.loads(first)["paths"]) == {
        "/health/state", "/items/page", "/items/{id}", "/items/changes", "/items/generic", "/items/untyped",
    }
