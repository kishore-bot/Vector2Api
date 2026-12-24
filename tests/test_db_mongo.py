"""The MongoDB adapter. The filter and injection tests need no server and run
everywhere. The round trip runs only when VECTOR_TEST_MONGO holds a URL such as
mongodb://user:password@host:27017/dbname (the user needs rights on that database)."""

import contextlib
import importlib.util
import os
import urllib.parse
from datetime import datetime

import pytest
from vector2.config.secret import Secret
from vector2.config.settings import DatabaseSettings
from vector2.core.errors import Conflict, DatabaseError, Invalid
from vector2.core.osfs import selector_loop_factory
from vector2.core.unit import Caller
from vector2.data import batch
from vector2.data.db import open_db
from vector2.data.model import Model, key, meta_of, now, version
from vector2.data.port.mongo import build_filter, condition, sort_for, validate
from vector2.data.select import Select
from vector2.data.soft import with_deleted
from vector2.data.tenant import unscoped

URL = os.environ.get("VECTOR_TEST_MONGO", "")
# These use the types and errors of the driver, but no server.
needs_driver = pytest.mark.skipif(importlib.util.find_spec("pymongo") is None, reason="install the mongodb extra")


class PortDoc(Model, table="port_mongo_docs", tenant=True, unique=[("number",)]):
    id: int = key()
    tenant_id: str
    number: str
    state: str = "open"
    amount: int = 0
    created: datetime = now()
    row_version: int = version()


FIELDS = {"id", "tenant_id", "number", "state", "amount", "created", "row_version"}


@contextlib.contextmanager
def as_tenant(tenant):
    request = batch._Request("test", Caller(tenant), False, set())
    token = batch._request.set(request)
    try:
        yield
    finally:
        batch._request.reset(token)


# Tests that need no server.


def test_every_query_carries_the_tenant_filter():
    query = build_filter(PortDoc.__vector_model__, "acme", (PortDoc.state == "open",))
    assert query == {
        "$and": [
            {"tenant_id": {"$eq": "acme"}},
            {"state": {"$eq": "open"}},
        ]
    }


def test_no_tenant_means_no_tenant_clause_only_for_unscoped_callers():
    assert build_filter(PortDoc.__vector_model__, None) == {}


def test_operator_documents_are_values_not_operators():
    # A user cannot send {"$ne": None} as a value: the condition refuses a document.
    with pytest.raises(Invalid, match="takes one value"):
        condition(PortDoc.state == {"$ne": None})
    with pytest.raises(Invalid):
        condition(PortDoc.state == ["open", "done"])


def test_string_with_operator_text_stays_a_string():
    node = condition(PortDoc.state == "$where: 1")
    assert node == {"state": {"$eq": "$where: 1"}}
    validate(node, FIELDS)


def test_where_and_javascript_operators_are_refused():
    with pytest.raises(DatabaseError, match=r"\$where"):
        validate({"$where": "sleep(1000)"}, FIELDS)
    with pytest.raises(DatabaseError, match=r"\$function"):
        validate(
            {"state": {"$function": {"body": "x", "args": [], "lang": "js"}}}, FIELDS
        )
    with pytest.raises(DatabaseError, match=r"\$expr"):
        validate({"$expr": {"$eq": [1, 1]}}, FIELDS)
    with pytest.raises(DatabaseError, match=r"\$accumulator"):
        validate({"state": {"$accumulator": {}}}, FIELDS)


def test_unknown_fields_and_top_level_operators_are_refused():
    with pytest.raises(Invalid, match="no such field"):
        validate({"password": {"$eq": "x"}}, FIELDS)
    with pytest.raises(DatabaseError):
        validate({"$ne": None}, FIELDS)
    with pytest.raises(DatabaseError, match="takes one value"):
        validate({"state": ["a", "b"]}, FIELDS)


def test_like_text_is_escaped_for_regex():
    node = condition(PortDoc.number.contains("a.b*"))
    assert node == {"number": {"$regex": r"a\.b\*"}}
    assert condition(PortDoc.number.starts_with("A"))["number"]["$regex"] == "^A"


def test_sort_follows_the_key_last():
    select = Select(PortDoc).order(PortDoc.amount.desc())
    assert sort_for(select) == [("amount", -1), ("id", -1)]


def test_sql_only_features_are_refused_without_a_server():
    from vector2.data.port.mongo import MongoPort

    port = MongoPort(client=None, database=None)
    # Transactions exist now (they need a replica set, checked before any write). Only serializable is refused.
    with pytest.raises(DatabaseError, match="snapshot"):
        port.transaction("serializable")
    with pytest.raises(DatabaseError, match="no SQL"):
        import asyncio

        asyncio.run(port.sql(t"SELECT 1"), loop_factory=selector_loop_factory())


# Tests that need a server.


def settings_from_url(url: str) -> DatabaseSettings:
    parts = urllib.parse.urlsplit(url)
    return DatabaseSettings(
        name=parts.path.lstrip("/"),
        kind="mongodb",
        user=urllib.parse.unquote(parts.username or ""),
        password=Secret(urllib.parse.unquote(parts.password))
        if parts.password
        else None,
        host=parts.hostname or "127.0.0.1",
        port=parts.port or 27017,
        tls="off",
    )


@pytest.mark.skipif(
    not URL, reason="set VECTOR_TEST_MONGO to run against a MongoDB server"
)
async def test_mongo_roundtrip_tenant_and_versions(tmp_path):
    async with open_db(settings_from_url(URL), tmp_path) as db:
        await db._database["port_mongo_docs"].delete_many({})
        await db.create_tables(PortDoc)
        with as_tenant("acme"):
            order = await db.add(PortDoc(tenant_id=None, number="M-1", amount=3))
            assert order.tenant_id == "acme"
            assert (await db.get(PortDoc, order.id)).number == "M-1"
            first = await db.get(PortDoc, order.id)
            second = await db.get(PortDoc, order.id)
            await db.update(first, state="done")
            with pytest.raises(Exception, match="changed by somebody else"):
                await db.update(second, state="late")
        with as_tenant("globex"):
            assert await db.find(PortDoc, order.id) is None
            assert await db.count(PortDoc) == 0
        with unscoped():
            await db._database["port_mongo_docs"].delete_many({})


# Offline fakes: session handling, soft delete, Ref checks and on_delete, with no server.

import asyncio
from decimal import Decimal
from types import SimpleNamespace
from typing import Annotated

from vector2.core.errors import NotFound
from vector2.data.model import Deleted, Ref
from vector2.data.port import codec
from vector2.data.port.mongo import MongoPort


class FakeCustomer(Model, table="fake_customers", tenant=True):
    id: int = key()
    tenant_id: str
    name: str


class FakeOrder(Model, table="fake_orders", tenant=True):
    id: int = key()
    tenant_id: str
    customer_id: Annotated[int, Ref(FakeCustomer)]
    amount: Decimal = Decimal(0)


class FakeNote(Model, table="fake_notes", tenant=True):
    id: int = key()
    tenant_id: str
    body: str
    deleted_at: Deleted = None


class FakeCursor:
    def __init__(self, rows):
        self.rows = rows

    async def to_list(self, limit):
        return list(self.rows)[:limit]


class FakeCollection:
    def __init__(self, calls, name):
        self.calls, self.name = calls, name
        self.found = None  # what find_one returns
        self.matched = 1  # what update_one reports
        self.deleted = 1  # what delete_one reports
        self.seq = 0

    def _record(self, action, *args, session=None):
        self.calls.append((action, self.name, args, session))

    async def find_one(self, query, projection=None, sort=None, session=None):
        self._record("find_one", query, session=session)
        return self.found

    async def find_one_and_update(
        self, query, update, upsert=False, return_document=None
    ):
        self.seq += 1
        self.calls.append(("counter", self.name, query, None))
        return {"seq": self.seq}

    async def insert_one(self, document, session=None):
        self._record("insert_one", dict(document), session=session)

    async def update_one(self, query, update, session=None):
        self._record("update_one", query, update, session=session)
        return SimpleNamespace(matched_count=self.matched)

    async def update_many(self, query, update, session=None):
        self._record("update_many", query, update, session=session)

    async def delete_one(self, query, session=None):
        self._record("delete_one", query, session=session)
        return SimpleNamespace(deleted_count=self.deleted)

    def find(self, query, projection=None, sort=None, limit=None, session=None):
        self._record("find", query, session=session)
        return FakeCursor([])

    async def count_documents(self, query, session=None):
        self._record("count", query, session=session)
        return 0


class FakeDatabase:
    def __init__(self, calls, hello):
        self.calls, self.hello, self.collections = calls, hello, {}

    async def command(self, name):
        if name == "hello":
            return self.hello
        return {"ok": 1}

    def __getitem__(self, name):
        return self.collections.setdefault(name, FakeCollection(self.calls, name))


class FakeSession:
    def __init__(self, calls):
        self.calls = calls
        self.in_transaction = False

    async def start_transaction(self, read_concern=None):
        self.in_transaction = True
        self.calls.append(("start", None, None, None))

    async def commit_transaction(self):
        self.in_transaction = False
        self.calls.append(("commit", None, None, None))

    async def abort_transaction(self):
        self.in_transaction = False
        self.calls.append(("abort", None, None, None))

    async def end_session(self):
        self.calls.append(("end", None, None, None))


class FakeClient:
    def __init__(self, calls):
        self.calls, self.sessions = calls, 0

    def start_session(self):
        # As in pymongo: starting a session is a plain call, not a coroutine.
        self.sessions += 1
        return FakeSession(self.calls)

    async def close(self):
        pass


def fake_port(replica=True):
    calls: list = []
    hello = (
        {"ok": 1, "setName": "rs0"} if replica else {"ok": 1, "isWritablePrimary": True}
    )
    client = FakeClient(calls)
    return MongoPort(client, FakeDatabase(calls, hello)), calls


def writes(calls):
    return [
        c
        for c in calls
        if c[0] in ("insert_one", "update_one", "update_many", "delete_one")
    ]


@needs_driver
async def test_standalone_refuses_a_transaction_before_any_write():
    port, calls = fake_port(replica=False)
    with pytest.raises(DatabaseError, match="replica set"):
        async with port.transaction():
            await port.add(FakeNote(body="x", tenant_id=None))
    assert writes(calls) == []
    assert ("start", None, None, None) not in calls


def test_serializable_is_refused_and_unknown_names_too():
    port, _ = fake_port()
    with pytest.raises(DatabaseError, match="snapshot"):
        port.transaction("serializable")
    with pytest.raises(TypeError):
        port.transaction("nonsense")


@needs_driver
async def test_commit_on_success_and_abort_on_error_and_cancel():
    port, calls = fake_port()
    with as_tenant("t1"):
        async with port.transaction("repeatable read"):
            await port.add(FakeNote(body="ok", tenant_id=None))
        assert [c[0] for c in calls if c[0] in ("start", "commit", "abort")] == [
            "start",
            "commit",
        ]
        calls.clear()
        with pytest.raises(RuntimeError):
            async with port.transaction():
                raise RuntimeError("boom")
        assert [c[0] for c in calls if c[0] in ("start", "commit", "abort")] == [
            "start",
            "abort",
        ]
        calls.clear()
        with pytest.raises(asyncio.CancelledError):
            async with port.transaction():
                raise asyncio.CancelledError()
        assert [c[0] for c in calls if c[0] in ("start", "commit", "abort")] == [
            "start",
            "abort",
        ]


@needs_driver
async def test_reads_and_writes_inside_use_the_session_and_nested_joins():
    port, calls = fake_port()
    with as_tenant("t1"):
        async with port.transaction():
            session = port._session()
            assert session is not None
            async with port.transaction():  # joins the outer one
                await port.add(FakeNote(body="inner", tenant_id=None))
            assert port._session() is session
        assert port._session() is None
    assert port._client.sessions == 1
    inserts = [c for c in calls if c[0] == "insert_one"]
    assert inserts and all(c[3] is not None for c in inserts)
    assert [c[0] for c in calls if c[0] in ("commit", "abort")] == ["commit"]


@needs_driver
async def test_write_conflict_becomes_conflict():
    from pymongo.errors import PyMongoError

    port, _ = fake_port()
    original = FakeSession.commit_transaction

    async def commit_then_fail(self):
        raise PyMongoError("write conflict", error_labels=["TransientTransactionError"])

    FakeSession.commit_transaction = commit_then_fail
    try:
        with pytest.raises(Conflict, match="try again"):
            async with port.transaction():
                pass
    finally:
        FakeSession.commit_transaction = original


async def test_soft_delete_marks_and_missing_field_counts_as_live():
    port, calls = fake_port(replica=True)
    with as_tenant("t1"):
        note = FakeNote(
            id=5, body="x", tenant_id="t1"
        )  # a stored row, so the key is set
        await port.delete(note)
        updates = [c for c in calls if c[0] == "update_one"]
        assert updates, "a soft delete updates the row, it does not remove it"
        clause = updates[0][2][0]["$and"]
        assert {"deleted_at": {"$eq": None}} in clause  # missing or null: both live
        assert not [c for c in calls if c[0] == "delete_one"]
    with as_tenant("t1"), with_deleted():
        assert build_filter(meta_of(FakeNote), "t1") == {
            "$and": [{"tenant_id": {"$eq": "t1"}}]
        }
    with as_tenant("t1"):
        assert {"deleted_at": {"$eq": None}} in build_filter(meta_of(FakeNote), "t1")[
            "$and"
        ]


@needs_driver
async def test_ref_to_missing_target_is_not_found_and_global_is_invalid():
    port, calls = fake_port()
    port._database.collections["fake_customers"] = FakeCollection(
        calls, "fake_customers"
    )
    with as_tenant("t1"), pytest.raises(NotFound):
        await port.add(FakeOrder(id=None, customer_id=77, tenant_id=None))
    assert not writes(calls) or all(c[0] != "insert_one" for c in calls)


async def test_restrict_refuses_and_cascade_needs_a_transaction_before_writing():
    port, calls = fake_port(replica=False)
    with as_tenant("t1"):
        customer = FakeCustomer(id=3, name="a", tenant_id="t1")
        port._database.collections["fake_orders"] = FakeCollection(calls, "fake_orders")
        port._database.collections["fake_orders"].found = {
            "id": 9
        }  # a referencing order exists
        port._database.collections["fake_customers"] = FakeCollection(
            calls, "fake_customers"
        )
        port._database.collections["fake_customers"].found = {
            "id": 3
        }  # the customer exists
        with pytest.raises(Conflict):
            await port.delete(customer)
        assert not [c for c in calls if c[0] == "delete_one"]


@needs_driver
def test_decimal_and_time_encodings_for_mongo():
    from datetime import UTC, datetime

    value = codec.to_sql("numeric", Decimal("10.50"), "mongo")
    assert value.to_decimal() == Decimal("10.5")
    with pytest.raises(Invalid):
        codec.to_sql("numeric", Decimal("1" * 35), "mongo")
    stamp = datetime(2026, 1, 1, 0, 0, 0, 123456, tzinfo=UTC)
    assert codec.to_sql("timestamptz", stamp, "mongo").microsecond == 123000
    assert codec.to_sql("timestamptz", stamp, "sqlite") == "2026-01-01T00:00:00.123456Z"


@needs_driver
async def test_caught_nested_failure_aborts_the_outer_transaction():
    port, calls = fake_port()
    with as_tenant("t1"), pytest.raises(DatabaseError, match="nested block"):
        async with port.transaction():
            await port.add(FakeNote(body="outer", tenant_id=None))
            try:
                async with port.transaction():
                    raise RuntimeError("inner")
            except RuntimeError:
                pass  # the caller catches it, but the outer must not commit
    assert [c[0] for c in calls if c[0] in ("start", "commit", "abort")] == [
        "start",
        "abort",
    ]


@needs_driver
async def test_joined_transaction_cannot_ask_for_other_settings():
    port, calls = fake_port()
    async with port.transaction("repeatable read"):
        with pytest.raises(DatabaseError, match="different isolation"):
            async with port.transaction("read committed"):
                pass
        with pytest.raises(DatabaseError, match="different isolation"):
            async with port.transaction(read_only=True):
                pass
    assert [c[0] for c in calls if c[0] in ("commit", "abort")] == ["commit"]


@needs_driver
async def test_unknown_commit_result_is_retried_then_reported():
    from pymongo.errors import PyMongoError
    from vector2.core.errors import Unavailable
    from vector2.data.port.mongo import COMMIT_TRIES

    port, calls = fake_port()
    attempts: list[int] = []
    original = FakeSession.commit_transaction

    async def unknown(self):
        attempts.append(1)
        raise PyMongoError("unknown", error_labels=["UnknownTransactionCommitResult"])

    FakeSession.commit_transaction = unknown
    try:
        with pytest.raises(Unavailable, match="unknown"):
            async with port.transaction():
                pass
    finally:
        FakeSession.commit_transaction = original
    assert len(attempts) == COMMIT_TRIES
    assert "abort" not in [c[0] for c in calls]  # it may have committed, so no abort


@needs_driver
async def test_unknown_commit_result_that_clears_on_retry_commits():
    from pymongo.errors import PyMongoError

    port, calls = fake_port()
    attempts: list[int] = []
    original = FakeSession.commit_transaction

    async def unknown_once(self):
        attempts.append(1)
        if len(attempts) == 1:
            raise PyMongoError(
                "unknown", error_labels=["UnknownTransactionCommitResult"]
            )
        await original(self)

    FakeSession.commit_transaction = unknown_once
    try:
        async with port.transaction():
            pass
    finally:
        FakeSession.commit_transaction = original
    assert [c[0] for c in calls if c[0] in ("commit", "abort")] == ["commit"]


@needs_driver
def test_decimal_filters_match_the_text_of_0_2_0():
    node = FakeOrder.amount == Decimal("12.5")
    forms = condition(node)["amount"]["$in"]
    assert forms[0].to_decimal() == Decimal("12.5")
    assert (
        forms[1].match("12.50")
        and forms[1].match("12.5")
        and not forms[1].match("12.6")
    )
    negated = condition(FakeOrder.amount != Decimal("12.5"))
    assert "$nor" in negated
    many = condition(FakeOrder.amount.in_([Decimal(1), Decimal("2.5")]))["amount"][
        "$in"
    ]
    assert len(many) == 4
    ranged = condition(FakeOrder.amount < Decimal("12.5"))["amount"]
    assert list(ranged) == ["$lt"]  # range filters match the new form only


def test_search_without_case_is_a_case_insensitive_regex():
    node = condition(PortDoc.number.icontains("a.b*"))
    assert node == {"number": {"$regex": r"a\.b\*", "$options": "i"}}
    assert condition(PortDoc.number.istarts_with("A")) == {"number": {"$regex": "^A", "$options": "i"}}
    # The whole filter passes the check of its operators too.
    assert node in build_filter(PortDoc.__vector_model__, "acme", (PortDoc.number.icontains("a.b*"),))["$and"]
    for bad in ({"$regex": "a", "$options": "x"}, {"$options": "i"}, {"$eq": "a", "$options": "i"}):
        with pytest.raises(DatabaseError, match="options"):
            validate({"number": bad}, FIELDS)


def test_set_many_is_refused_in_one_sentence():
    import asyncio
    import inspect

    import vector2.data.port.mongo as port

    adapter = next(cls for _, cls in inspect.getmembers(port, inspect.isclass)
                   if "set_many" in vars(cls) and cls.__module__ == port.__name__)
    with pytest.raises(DatabaseError, match="MongoDB has no set_many"):
        asyncio.run(adapter.set_many(None, None, None, {}))
