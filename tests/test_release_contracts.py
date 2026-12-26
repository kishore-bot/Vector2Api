"""Focused offline proof for release API and migration checks."""

import copy
import json

import pytest

from vector2.devtools.guard.task import _KEYS_SCHEMA, _migrations
from vector2.cli.release_contracts import check_migrations, require_compatible
from vector2.core.errors import CliError
from vector2.data.migrate import history


@pytest.fixture
def contract():
    operation = {
        "operationId": "Products.get",
        "security": [{"bearer": []}],
        "responses": {
            "200": {
                "description": "Success",
                "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Product"}}},
            },
        },
    }
    return {
        "openapi": "3.1.0",
        "info": {"title": "Vector2API", "version": "1.0.0"},
        "x-vector-limits": dict.fromkeys(
            ("bodyBytes", "headerBytes", "queryBytes", "requestDeadlineSeconds",
             "writeTimeoutSeconds", "tenantInFlight", "tenantRequestsPerSecond", "tenantBurst"),
            1024,
        ),
        "paths": {"/private-products": {"get": operation}},
        "components": {
            "securitySchemes": {"bearer": {"type": "http", "scheme": "bearer"}},
            "schemas": {
                "Product": {
                    "type": "object",
                    "properties": {
                        "description": {"type": "string"},
                        "details": {"$ref": "#/components/schemas/Detail"},
                    },
                },
                "Detail": {
                    "type": "object",
                    "properties": {"nested": {"$ref": "#/components/schemas/Product"}},
                },
            },
        },
    }


def _baseline(tmp_path, contract):
    path = tmp_path / "private-baseline.json"
    path.write_text(json.dumps(contract), encoding="utf-8")
    return path


def test_additive_routes_and_documentation(tmp_path, contract):
    baseline = _baseline(tmp_path, contract)
    current = copy.deepcopy(contract)
    current["info"]["version"] = "1.1.0"
    path = current["paths"]["/private-products"]
    path["get"]["tags"] = ["Documentation only"]
    path["get"]["responses"]["200"]["description"] = "Changed prose"
    current["components"]["schemas"]["Product"]["description"] = "Changed prose"
    current["components"]["schemas"]["Product"]["properties"]["description"]["examples"] = ["sample"]
    current["components"]["securitySchemes"]["bearer"]["description"] = "Changed prose"
    current["components"]["schemas"]["Extra"] = {"type": "string"}
    path["post"] = {
        "operationId": "Products.add", "responses": {
            "200": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Extra"}}}},
        },
    }
    current["paths"]["/private-new"] = {
        "get": {"operationId": "Products.find", "responses": {"200": {"description": "OK"}}},
    }
    require_compatible(baseline, current)


@pytest.mark.parametrize("case, expected", [
    ("removed", "was removed"),
    ("renamed", "changed"),
    ("security", "changed"),
    ("permission", "changed"),
    ("limits", "Global HTTP limits changed"),
    ("scheme", "changed security scheme"),
    ("nested", "changed contract component"),
    ("property", "changed contract component"),
    ("missing-ref", "current contract"),
    ("external-ref", "current contract"),
    ("added-invalid", "current contract"),
])
def test_release_refuses_incompatible_or_invalid_contract(tmp_path, contract, case, expected):
    baseline = _baseline(tmp_path, contract)
    current = copy.deepcopy(contract)
    paths = current["paths"]
    operation = paths["/private-products"]["get"]
    schemas = current["components"]["schemas"]
    match case:
        case "removed":
            paths.clear()
        case "renamed":
            operation["operationId"] = "Products.private-name"
        case "security":
            operation["security"] = []
        case "permission":
            operation["x-vector-permission"] = "private-role"
        case "limits":
            current["x-vector-limits"]["bodyBytes"] -= 1
        case "scheme":
            current["components"]["securitySchemes"]["bearer"]["scheme"] = "basic"
        case "nested":
            schemas["Detail"]["required"] = ["nested"]
        case "property":
            schemas["Product"]["properties"]["description"]["type"] = "number"
        case "missing-ref":
            del schemas["Detail"]
        case "external-ref":
            schemas["Detail"]["properties"]["nested"]["$ref"] = "https://example.com/private-schema"
        case "added-invalid":
            paths["/private-new"] = {"post": {}}
    with pytest.raises(CliError, match=expected) as caught:
        require_compatible(baseline, current)
    assert "private-" not in str(caught.value)


@pytest.mark.parametrize("raw", [
    b'{"private-incomplete":',
    b'{"openapi": "private-one", "openapi": "private-two"}',
    b'{"number": NaN}',
    pytest.param(b"[" * 120 + b"0" + b"]" * 120, id="nested-120-deep"),
    pytest.param(b" " * (8 * 1024 * 1024 + 1), id="over-8MiB"),
])
def test_malformed_baseline_is_bounded_and_sanitized(tmp_path, contract, raw):
    path = tmp_path / "private-baseline.json"
    path.write_bytes(raw)
    with pytest.raises(CliError, match="previous") as caught:
        require_compatible(path, contract)
    assert "private-" not in str(caught.value)


def _revisions(root, *snapshots):
    folder = root / "migrations"
    folder.mkdir(exist_ok=True)
    checksums = []
    for index, schema in enumerate(snapshots, 1):
        data = {
            "format": 1, "version": index, "name": "private_revision", "schema": schema,
            "parent": checksums[-1] if checksums else "", "renames": {},
        }
        checksum = history.digest(data)
        name = f"{index:04d}_private_revision.json"
        (folder / name).write_text(json.dumps(data | {"checksum": checksum}), encoding="utf-8")
        checksums.append(checksum)
    return checksums


def _table(*columns):
    return {"columns": dict.fromkeys(columns, "bigint"), "indexes": {}, "rules": {}}


def test_destructive_migration_requires_its_exact_checksum(tmp_path):
    keys = {history.KEYS: _KEYS_SCHEMA}
    first = keys | {"private_table": _table("id", "old_field")}
    second = keys | {"private_table": _table("id")}
    initial, destructive = _revisions(tmp_path, first, second)
    for approved in (set(), {initial}, {"a" * 64}):
        with pytest.raises(CliError, match="R221") as caught:
            check_migrations(tmp_path, approved)
        assert "private_" not in str(caught.value)
    check_migrations(tmp_path, {destructive})
    codes = set()
    _migrations(tmp_path, codes)
    assert codes == {"G221"}
    _, changed = _revisions(tmp_path, first, keys)
    assert changed != destructive
    with pytest.raises(CliError, match="R221"):
        check_migrations(tmp_path, {destructive})


def test_approval_cannot_override_invalid_idempotency_schema(tmp_path):
    schema = copy.deepcopy(_KEYS_SCHEMA)
    schema["columns"]["answer"] = "bigint"
    first, destructive = _revisions(tmp_path, {history.KEYS: _KEYS_SCHEMA}, {history.KEYS: schema})
    with pytest.raises(CliError, match="R221"):
        check_migrations(tmp_path, {first, destructive})


def test_approval_cannot_override_invalid_history(tmp_path):
    first, = _revisions(tmp_path, {history.KEYS: _KEYS_SCHEMA})
    path = tmp_path / "migrations" / "0001_private_revision.json"
    path.write_text("{}", encoding="utf-8")
    with pytest.raises(CliError, match="R220") as caught:
        check_migrations(tmp_path, {first})
    assert "private_" not in str(caught.value)


def test_safe_history_and_malformed_approval(tmp_path):
    keys = {history.KEYS: _KEYS_SCHEMA}
    _revisions(tmp_path, keys, keys | {"products": _table("id")})
    check_migrations(tmp_path, set())
    with pytest.raises(CliError, match="R220") as caught:
        check_migrations(tmp_path, {"private-approval"})
    assert "private-" not in str(caught.value)


def test_release_check_accepts_previous_vector_export(tmp_path):
    from vector2 import App, query, unit
    from vector2.api.openapi import openapi

    @unit
    class Products:
        @query(public=True)
        def item(self) -> str:
            return "item"

    @unit
    class Health:
        @query(public=True)
        def ready(self) -> bool:
            return True

    baseline = _baseline(tmp_path, openapi(App(Products)))
    require_compatible(baseline, openapi(App(Products, Health)))
