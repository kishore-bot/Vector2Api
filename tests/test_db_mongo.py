"""The MongoDB adapter. The filter and injection tests need no server and run
everywhere. The round trip runs only when VECTOR_TEST_MONGO holds a URL such as
mongodb://user:password@host:27017/dbname (the user needs rights on that database)."""

import contextlib
import os
import urllib.parse
from datetime import datetime

import pytest

from vector2.config.secret import Secret
from vector2.config.settings import DatabaseSettings
from vector2.core.errors import DatabaseError, Invalid
from vector2.core.unit import Caller
from vector2.data import batch
from vector2.data.db import open_db
from vector2.data.model import Model, key, now, version
from vector2.data.port.mongo import build_filter, condition, sort_for, validate
from vector2.data.select import Select
from vector2.data.tenant import unscoped
from vector2.core.osfs import selector_loop_factory

URL = os.environ.get("VECTOR_TEST_MONGO", "")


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
    assert query == {"$and": [
        {"tenant_id": {"$eq": "acme"}},
        {"state": {"$eq": "open"}},
    ]}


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
        validate({"state": {"$function": {"body": "x", "args": [], "lang": "js"}}}, FIELDS)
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
    with pytest.raises(DatabaseError, match="no transactions"):
        port.transaction()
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
        password=Secret(urllib.parse.unquote(parts.password)) if parts.password else None,
        host=parts.hostname or "127.0.0.1",
        port=parts.port or 27017,
        tls="off",
    )


@pytest.mark.skipif(not URL, reason="set VECTOR_TEST_MONGO to run against a MongoDB server")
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
