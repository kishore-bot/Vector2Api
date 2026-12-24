"""Postman and Bruno files are deterministic views of the compiled app."""

import json
from collections.abc import AsyncIterator
from dataclasses import dataclass
from pathlib import PurePosixPath

from vector2 import App, Caller, Secret, command, query, stream, unit
from vector2.api.collections import bruno, postman


@dataclass
class Change:
    units: int
    passphrase: Secret


@unit(path="/inventory")
class Inventory:
    @query(public=True, path="/{name}")
    def read(self, name: str, search: str, marker: str = "private-fixture-default") -> str:
        return name

    @command(method="PATCH", path="/{name}", idempotent=True, allow="stock:write")
    async def update(self, name: str, change: Change) -> int:
        return change.units

    @command(method="PUT", path="/batch", public=True)
    def batch_update(self, changes: list[Change]) -> int:
        return len(changes)

    @stream(public=True)
    async def alerts(self) -> AsyncIterator[int]:
        yield 1


def inventory():
    return App(
        Inventory,
        tokens={"private-fixture-token": Caller("sample", permissions=("stock:write",))},
        config={"database": {"name": "fixture", "user": "fixture"}},
    )


def test_postman_exports_operations_as_v21_requests_without_defaults():
    app = inventory()
    collection = postman(app)
    assert collection["info"]["schema"].endswith("/v2.1.0/collection.json")
    entries = {entry["name"]: entry["request"] for entry in collection["item"]}
    assert set(entries) == {operation.name for operation in app._operations}
    assert collection == postman(inventory())
    overview = entries["Inventory.read"]
    assert overview["method"] == "GET"
    assert overview["url"]["raw"] == "{{base_url}}/inventory/:name"
    assert overview["url"]["variable"][0]["value"] == "{{path_name}}"
    assert [(p["key"], p["disabled"]) for p in overview["url"]["query"]] == [
        ("search", False), ("marker", True),
    ]
    assert overview["auth"] == {"type": "noauth"}
    edit = entries["Inventory.update"]
    assert edit["method"] == "PATCH"
    assert edit["auth"]["bearer"][0]["value"] == "{{token}}"
    assert "Idempotency-Key" in {header["key"] for header in edit["header"]}
    assert '"units": {{body_units}}' in edit["body"]["raw"]
    assert '"passphrase": {{body_passphrase}}' in edit["body"]["raw"]
    assert entries["Inventory.batch_update"]["body"]["raw"] == "{{body}}"
    assert entries["Inventory.alerts"]["header"] == [
        {"key": "Accept", "value": "text/event-stream", "disabled": False}
    ]
    assert "private-fixture-" not in json.dumps(collection)


def test_bruno_exports_one_safe_file_per_operation_with_client_variables():
    app = inventory()
    files = bruno(app)
    assert files == bruno(inventory())
    assert json.loads(files["bruno.json"])["type"] == "collection"
    requests = {
        content.splitlines()[1].removeprefix("  name: "): content
        for path, content in files.items() if path.endswith(".bru")
    }
    assert len(files) == len(app._operations) + 1
    assert set(requests) == {op.name for op in app._operations}
    assert all(PurePosixPath(name).name == name for name in files)
    assert all("private-fixture-" not in content for content in files.values())

    read = requests["Inventory.read"]
    assert "url: {{base_url}}/inventory/:name?search={{query_search}}" in read
    assert "auth: none" in read
    assert "search: {{query_search}}" in read
    assert "~marker: {{query_marker}}" in read
    assert "params:path {\n  name: {{path_name}}\n}" in read
    update = requests["Inventory.update"]
    assert "patch {" in update
    assert "auth:bearer {\n  token: {{token}}\n}" in update
    assert "~Idempotency-Key: {{idempotency_key}}" in update
    assert '"passphrase": {{body_passphrase}}' in update
    assert "body:json {\n  {{body}}\n}" in requests["Inventory.batch_update"]
    assert "Accept: text/event-stream" in requests["Inventory.alerts"]
