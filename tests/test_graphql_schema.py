"""GraphQL compiles and projects application contracts without dispatch."""

import builtins
import json
from collections.abc import AsyncIterator
from dataclasses import dataclass

import pytest

from vector2 import App, Caller, Db, Model, command, key, query, stream, unit
from vector2.api.graphql import graphql_contracts
from vector2.core.errors import StartupError


@dataclass
class Entry:
    id: int
    title: str


@dataclass
class Batch:
    entries: list[Entry]


class Row(Model):
    id: int = key()
    name: str
    hidden: str


@unit
class Ledger:
    db: Db

    page = query(Row).where(Row.hidden == "private-predicate").only(Row.id, Row.name).page(2, most=5)

    @query(path="/{id}")
    def read(self, id: int, note: str | None = "private-default") -> list[Entry]: ...

    @command(allow="ledger:write")
    async def submit(self, batch: Batch) -> Entry: ...

    @stream
    async def updates(self) -> AsyncIterator[int]:
        yield 1


@unit
class Health:
    @query(public=True)
    def ready(self) -> bool: ...


def app(*units):
    return App(
        *units, config={"database": {"name": "demo", "user": "demo"}},
        tokens={"private-token": Caller("private-tenant")},
    )


@pytest.fixture
def contract():
    pytest.importorskip("graphql")
    return graphql_contracts(app(Ledger, Health))


def prepare(contract, query, **options):
    return contract.prepare(json.dumps({"query": query, **options}).encode())


def code_only(code):
    return {"message": code, "extensions": {"code": code}}


def test_path_query_variables_typed_list_aliases_and_native_page(contract):
    calls, finish = prepare(
        contract,
        """
        query Items($id: Int64!, $include: Boolean!) {
          chosen: Ledger_read(path_id: $id, query_note: "private-argument") { ...EntryId }
          page: Ledger_page(query_limit: "2") { rows { id name } next_cursor }
          Health_ready @include(if: $include)
        }
        fragment EntryId on Output3 { id }
        """.replace("Output3", _entry_type(contract.sdl)),
        variables={"id": "9007199254740993", "include": False},
    )
    assert [contract.operations[index].path for index, _, _ in calls] == ["/ledger/{id}", "/ledger/page"]
    assert [values for _, values, _ in calls] == [
        {"id": "9007199254740993", "note": "private-argument"}, {"limit": "2"},
    ]
    assert all(not body for _, _, body in calls)
    assert json.loads(finish([
        (None, b'[{"id":9007199254740993,"title":"omitted"}]'),
        (None, b'{"rows":[{"id":1,"name":"visible","hidden":"private-column"}],"next_cursor":null}'),
    ])) == {"data": {
        "chosen": [{"id": "9007199254740993"}],
        "page": {"rows": [{"id": "1", "name": "visible"}], "next_cursor": None},
    }}


def _entry_type(sdl):
    import re

    return re.search(r"Ledger_read[^\n]*: \[(Output\d+)\]", sdl).group(1)


def test_mutation_input_and_partial_error_privacy(contract):
    calls, finish = prepare(contract, """
        mutation {
          first: Ledger_submit(body: {entries: [{id: "5", title: "alpha"}]}) { id }
          next: Ledger_submit(body: {entries: [{id: "6", title: "beta"}]}) { id }
        }
    """)
    assert [contract.operations[index].method for index, _, _ in calls] == ["POST", "POST"]
    assert [json.loads(body) for _, _, body in calls] == [
        {"entries": [{"id": 5, "title": "alpha"}]}, {"entries": [{"id": 6, "title": "beta"}]},
    ]
    raw = finish([("E_FORBIDDEN", b'{"error":{"message":"private-error"}}'), (None, b'{"id":6}')])
    assert json.loads(raw) == {
        "data": {"first": None, "next": {"id": "6"}}, "errors": [code_only("E_FORBIDDEN")],
    }
    assert b"private-error" not in raw


def test_limits_are_expanded_and_rejected_before_calls(contract):
    import vector2.api.graphql as planner

    # Even when GraphQL would merge these identical fields, their expansions count.
    branches = "...F " * 12
    leaves = "Health_ready " * 24
    query = f"query {{ {branches} }} fragment F on Query {{ {leaves} }}"
    tests = [
        query,
        "query { " + " ".join(f"a{i}: Health_ready" for i in range(17)) + " }",
        "query " + "{ __typename " * 11 + "}" * 11,
        "query A { Health_ready } query B { Health_ready }",
    ]
    for query in tests:
        calls, finish = prepare(contract, query)
        assert not calls and json.loads(finish([])) == {"errors": [code_only("E_GRAPHQL_LIMIT")]}
    # Inline fragments add no field depth. A genuinely nested selection is
    # checked before type validation, even when the scalar itself is invalid.
    nested = "{ " + "Health_ready { " * planner.MAX_DEPTH + "__typename" + " }" * (planner.MAX_DEPTH + 1)
    calls, finish = prepare(contract, nested)
    assert not calls and json.loads(finish([])) == {"errors": [code_only("E_GRAPHQL_LIMIT")]}


def test_selection_cost_includes_list_expansion(contract, monkeypatch):
    import vector2.api.graphql as planner

    monkeypatch.setattr(planner, "MAX_WEIGHTED_COMPLEXITY", 8)
    calls, finish = prepare(contract, '{ Ledger_page { rows { id name } } }')
    assert not calls
    assert json.loads(finish([])) == {"errors": [code_only("E_GRAPHQL_LIMIT")]}


def test_alias_limit_applies_inside_one_operation(contract):
    columns = " ".join(f"label{i}: name" for i in range(17))
    calls, finish = prepare(contract, "{ Ledger_page { rows { " + columns + " } } }")
    assert not calls
    assert json.loads(finish([])) == {"errors": [code_only("E_GRAPHQL_LIMIT")]}


def test_refuses_invalid_documents_variables_and_schema_inspection(contract):
    tests = [
        (b'[{"query":"{ Health_ready }"}]', "E_GRAPHQL_PARSE"),
        (b'{"query":"{ Health_ready }","variables":{"x":1,"x":2}}', "E_GRAPHQL_PARSE"),
        (b'{"query":"{ Health_ready private_field }"}', "E_GRAPHQL_VALIDATION"),
        (b'{"query":"{ Health_ready __schema { queryType { name } } }"}', "E_GRAPHQL_VALIDATION"),
        (b'{"query":"query X($n:Int64!,$n:Int64!){ Ledger_read(path_id:$n){id} }"}',
         "E_GRAPHQL_VALIDATION"),
        (b'{"query":"query X($n:Int64!){ Health_ready Ledger_read(path_id:$n){id} }",'
         b'"variables":{"n":"private-argument"}}', "E_GRAPHQL_VALIDATION"),
        (b'{"query":"{ ...F } fragment F on Query { ...F }"}', "E_GRAPHQL_VALIDATION"),
    ]
    for body, expected in tests:
        calls, finish = contract.prepare(body)
        assert not calls
        assert json.loads(finish([])) == {"errors": [code_only(expected)]}
        assert b"private" not in finish([])


def test_schema_is_deterministic_and_introspection_is_opt_in(contract):
    enabled = graphql_contracts(app(Health, Ledger), introspection=True)
    assert contract.sdl == enabled.sdl
    calls, finish = prepare(enabled, "{ __schema { queryType { name } } }")
    assert not calls
    assert json.loads(finish([])) == {"data": {"__schema": {"queryType": {"name": "Query"}}}}
    assert "private-" not in contract.sdl
    assert "Ledger_updates" not in contract.sdl


def test_requires_optional_dependency_only_when_compiling(monkeypatch):
    original = builtins.__import__

    def missing(name, *args, **kwargs):
        if name == "graphql":
            raise ImportError(name)
        return original(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", missing)
    with pytest.raises(StartupError, match=r"\[graphql\]"):
        graphql_contracts(App(Health, config={}))
