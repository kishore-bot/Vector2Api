"""The Neo4j adapter. Most tests run with a small fake driver, so they check the
Cypher text, the parameters, the null rules, the tenant predicate, transactions
and error mapping without a server. The live round trip runs only when
VECTOR_TEST_NEO4J holds a URL such as bolt://user:password@host:7687/name."""

import contextlib
import os
import urllib.parse
import uuid
from datetime import UTC, date, datetime
from decimal import Decimal
from typing import Annotated, Any

import pytest
from vector2.config.secret import Secret
from vector2.config.settings import DatabaseSettings
from vector2.core.errors import (
    Conflict,
    DatabaseError,
    Invalid,
    NotFound,
    StartupError,
    Unavailable,
)
from vector2.core.unit import Caller, MaxLen, Range
from vector2.data import batch
from vector2.data.db import Db, open_db
from vector2.data.model import Deleted, Model, Ref, key, meta_of, now, version
from vector2.data.port import codec
from vector2.data.port.neo4j import (
    _COUNTER_CONSTRAINT,
    Neo4jPort,
    _Params,
    condition,
    q,
)
from vector2.data.select import Select

URL = os.environ.get("VECTOR_TEST_NEO4J", "")


class Customer(Model, table="port_neo_customers", tenant=True, unique=[("name",)]):
    id: int = key()
    tenant_id: str
    name: str
    created: datetime = now()
    row_version: int = version()


class Note(Model, table="port_neo_notes", tenant=True):
    id: int = key()
    tenant_id: str
    body: str
    state: str = "open"
    amount: int = 0
    deleted_at: Deleted = None
    row_version: int = version()


class Order(Model, table="port_neo_orders", tenant=True):
    id: int = key()
    tenant_id: str
    customer_id: Annotated[int, Ref(Customer)]
    price: Decimal = Decimal(0)
    note: str | None = None


class Limited(Model, table="port_neo_limited", tenant=True):
    id: int = key()
    tenant_id: str
    qty: Annotated[int, Range(0, 10)] = 0
    code: Annotated[str, MaxLen(3)] = "abc"


class Stock(Model, table="port_neo_stock", tenant=True):
    id: int = key()
    tenant_id: str
    quantity: int = 0


@contextlib.contextmanager
def as_tenant(tenant):
    request = batch._Request("test", Caller(tenant), False, set())
    token = batch._request.set(request)
    try:
        yield
    finally:
        batch._request.reset(token)


# A fake driver: it records every statement, and answers from a script.


class FakeResult:
    def __init__(self, rows):
        self._rows = rows

    async def data(self):
        return self._rows

    async def consume(self):
        return None


def counters(script):
    """Answers the key counter, which every add asks for, and leaves the rest to `script`."""

    def answer(cypher, params):
        if "c.seq" in cypher:
            return [{"seq": 1}]
        return script(cypher, params)

    return answer


class FakeTx:
    def __init__(self, driver, script, read_only):
        self.driver = driver
        self.script = script
        self.read_only = read_only
        self.committed = False
        self.rolled_back = False

    async def run(self, cypher, parameters=None):
        self.driver.statements.append((cypher, dict(parameters or {})))
        result = self.script(cypher, parameters or {})
        if isinstance(result, BaseException):
            raise result
        return FakeResult(result or [])

    async def commit(self):
        self.driver.commits += 1
        writes = any("CREATE (" in cypher for cypher, _ in self.driver.statements)
        if self.driver.commit_error and writes:
            raise self.driver.commit_error
        self.committed = True

    async def rollback(self):
        self.rolled_back = True

    def closed(self):
        return self.committed or self.rolled_back


class FakeSession:
    def __init__(self, driver, mode):
        self.driver = driver
        self.mode = mode

    async def begin_transaction(self, metadata=None, timeout=None):
        self.driver.begun += 1
        if self.driver.begin_errors:
            raise self.driver.begin_errors.pop(0)
        return FakeTx(self.driver, self.driver.script, self.mode == "READ")

    async def run(self, cypher):
        self.driver.schema.append(cypher)
        return FakeResult([])

    async def close(self):
        self.driver.closed_sessions += 1

    async def __aenter__(self):
        return self

    async def __aexit__(self, *exc):
        await self.close()


class FakeDriver:
    def __init__(self, script=None):
        self.script = script or (lambda cypher, params: [])
        self.statements: list[tuple[str, dict]] = []
        self.schema: list[str] = []
        self.begun = 0
        self.commits = 0
        self.closed_sessions = 0
        self.commit_error: BaseException | None = None
        self.begin_errors: list[BaseException] = []

    def session(self, database=None, default_access_mode="WRITE"):
        return FakeSession(self, default_access_mode)

    async def verify_connectivity(self, database=None):
        return None

    async def close(self):
        return None


def port_with(script=None) -> tuple[Neo4jPort, FakeDriver]:
    driver = FakeDriver(script)
    return Neo4jPort(driver, "neo4j", 10.0), driver


def cypher_of(driver: FakeDriver) -> list[str]:
    return [text for text, _ in driver.statements]


# Pure: the Cypher of conditions and quoting.


def test_values_are_parameters_never_text():
    params = _Params()
    text = condition(Customer.name == "x' OR 1=1 //", params)
    assert text == "n.`name` = $p0"
    assert params.values == {"p0": "x' OR 1=1 //"}


def test_names_are_quoted_and_escaped():
    assert q("a`b") == "`a``b`"
    with pytest.raises(Invalid):
        q("")


def test_none_compares_to_null_tests():
    assert condition(Note.deleted_at == None, _Params()) == "n.`deleted_at` IS NULL"
    assert condition(Note.deleted_at != None, _Params()) == "n.`deleted_at` IS NOT NULL"


def test_not_equal_keeps_rows_without_the_value_like_postgres():
    # Note.body is not nullable, so a plain comparison is enough. Order.note is nullable.
    params = _Params()
    text = condition(Order.note != "x", params)
    assert text == "(n.`note` IS NULL OR n.`note` <> $p0)"


def test_not_uses_coalesce_so_an_unknown_result_does_not_match():
    text = condition(~(Note.state == "open"), _Params())
    assert text == "(NOT coalesce(n.`state` = $p0, false))"


def test_like_is_a_plain_value_and_not_escaped_text():
    params = _Params()
    text = condition(Note.body.contains("50%_' x"), params)
    assert text == "n.`body` CONTAINS $p0"
    assert params.values["p0"] == "50%_' x"
    assert (
        condition(Note.body.starts_with("a"), _Params()) == "n.`body` STARTS WITH $p0"
    )


def test_in_with_nothing_matches_nothing():
    assert condition(Note.state.in_([]), _Params()) == "false"
    params = _Params()
    assert condition(Note.state.in_(["a", "b"]), params) == "n.`state` IN $p0"
    assert params.values == {"p0": ["a", "b"]}


def test_decimal_order_compares_the_hidden_sort_key_never_the_text():
    params = _Params()
    assert condition(Order.price > Decimal(1), params) == "n.`vector2_sort_price` > $p0"
    assert params.values["p0"] == codec.sort_key(Decimal(1))
    assert condition(Order.price <= Decimal("0.5"), _Params()) == (
        "n.`vector2_sort_price` <= $p0"
    )


def test_a_decimal_is_written_with_its_sort_key_and_a_null_is_written_with_neither():
    port, _ = port_with()
    props = port._props(meta_of(Order), {"price": Decimal("1.50"), "note": None})
    assert props["price"] == "1.5"
    assert props["vector2_sort_price"] == codec.sort_key(Decimal("1.5"))
    assert "note" not in props and "vector2_sort_note" not in props
    nulled = port._props(meta_of(Order), {"price": None})
    assert nulled == {}


def test_decimal_equality_and_in_are_exact_because_the_text_is_canonical():
    params = _Params()
    assert (
        condition(Order.price == Decimal("1.50"), params)
        == "n.`vector2_sort_price` = $p0"
    )
    assert params.values["p0"] == codec.sort_key(Decimal("1.5"))
    assert (
        condition(Order.price.in_([Decimal("2.0")]), _Params())
        == "n.`vector2_sort_price` IN $p0"
    )


def test_decimal_round_trips_and_equal_numbers_store_equal_text():
    stored = codec.to_sql("numeric", Decimal("1.50"), "neo4j")
    assert codec.from_sql("numeric", stored) == Decimal("1.50")
    assert stored == codec.to_sql("numeric", Decimal("1.5"), "neo4j")


def test_times_are_fixed_utc_text_that_sorts_in_time_order():
    early = datetime(2026, 1, 2, 3, 4, 5, 600, tzinfo=UTC)
    late = datetime(2026, 1, 2, 4, 0, tzinfo=UTC)
    text = codec.to_sql("timestamptz", early, "neo4j")
    assert text == "2026-01-02T03:04:05.000600+00:00"
    assert text < codec.to_sql("timestamptz", late, "neo4j")
    assert codec.from_sql("timestamptz", text) == early
    assert codec.to_sql("date", date(2026, 5, 1), "neo4j") == "2026-05-01"


# Statements: tenant, soft delete, versions, bounds, refs.


async def test_every_read_carries_the_tenant_predicate():
    def answer(cypher, params):
        if "count(n)" in cypher:
            return [{"count": 0}]
        return [
            {
                "props": {
                    "id": 1,
                    "tenant_id": "acme",
                    "body": "a",
                    "state": "open",
                    "amount": 0,
                    "row_version": 1,
                }
            }
        ]

    port, driver = port_with(answer)
    with as_tenant("acme"):
        await port.find(Note, 1)
        await port.all(Select(Note).where(Note.state == "open").limit(5))
        await port.count(Note)
    for text, params in driver.statements:
        assert "`tenant_id` = $" in text, text
        assert "acme" in params.values()
        assert "acme" not in text


async def test_soft_delete_hides_marked_rows_and_delete_marks_them():
    port, driver = port_with(
        lambda c, p: [{"id": "4:x:1"}] if "RETURN elementId" in c else []
    )
    note = Note(id=1, tenant_id="acme", body="a", row_version=1)
    with as_tenant("acme"):
        await port.delete(note)
    texts = cypher_of(driver)
    assert any("SET n.`deleted_at` = " in t for t in texts)
    assert not any("DELETE" in t for t in texts)
    port2, _ = port_with(lambda c, p: [])
    with as_tenant("acme"), pytest.raises(NotFound):
        await port2.get(Note, 1)


async def test_with_deleted_reads_hide_nothing():
    from vector2.data.soft import with_deleted

    port, driver = port_with(lambda c, p: [])
    with as_tenant("acme"), with_deleted():
        await port.find(Note, 1)
    assert "deleted_at" not in cypher_of(driver)[-1]


async def test_update_takes_the_lock_before_it_compares_the_version():
    port, driver = port_with(
        lambda c, p: (
            [
                {
                    "id": "4:x:1",
                    "props": {
                        "id": 1,
                        "tenant_id": "acme",
                        "body": "a",
                        "row_version": 2,
                    },
                }
            ]
            if "SET n.`body`" in c
            else []
        )
    )
    note = Note(id=1, tenant_id="acme", body="a", row_version=1)
    with as_tenant("acme"):
        await port.update(note, body="b")
    texts = cypher_of(driver)
    lock_at = next(i for i, t in enumerate(texts) if "vector2_lock" in t)
    write_at = next(i for i, t in enumerate(texts) if "SET n.`body`" in t)
    assert lock_at < write_at
    assert "n.`row_version` = $" in texts[write_at]
    assert "n.`row_version` = n.`row_version` + 1" in texts[write_at]


async def test_a_stale_version_is_a_conflict():
    def script(cypher, params):
        if "count(n)" in cypher:
            return [{"found": 1}]
        return []

    port, _ = port_with(script)
    note = Note(id=1, tenant_id="acme", body="a", row_version=1)
    with as_tenant("acme"), pytest.raises(Conflict, match="changed by somebody else"):
        await port.update(note, body="b")


async def test_change_puts_the_bound_in_the_match_after_the_lock():
    port, driver = port_with(
        lambda c, p: [
            {"id": "4:x:1", "props": {"id": 1, "tenant_id": "acme", "quantity": 3}}
        ]
    )
    with as_tenant("acme"):
        await port.change(Stock, 1, Stock.quantity.decrement(2, least=0))
    texts = cypher_of(driver)
    final = texts[-1]
    assert "n.`quantity` - $" in final and ">= $" in final
    assert "SET n.`quantity` = n.`quantity` - " in final


async def test_change_without_rows_is_not_found_or_conflict():
    def script(cypher, params):
        if "properties(n) AS props" in cypher and "SET" not in cypher:
            return [{"props": {"id": 1, "tenant_id": "acme", "quantity": 0}}]
        return []

    port, _ = port_with(script)
    with as_tenant("acme"), pytest.raises(Conflict, match="not enough left"):
        await port.change(Stock, 1, Stock.quantity.decrement(1))


async def test_add_checks_the_ref_target_before_it_creates_anything():
    port, driver = port_with(counters(lambda c, p: []))
    with as_tenant("acme"), pytest.raises(NotFound, match="Customer"):
        await port.add(Order(tenant_id=None, customer_id=7))
    assert not any("CREATE (n" in t for t in cypher_of(driver)), cypher_of(driver)


async def test_add_with_a_ref_creates_the_relationship_in_the_same_transaction():
    def script(cypher, params):
        if cypher.startswith("MATCH (t:`port_neo_customers`)"):
            return [{"id": "4:x:9"}]
        if cypher.startswith("CREATE (n:`port_neo_orders`)"):
            return [
                {
                    "id": "4:x:5",
                    "props": {
                        "id": 1,
                        "tenant_id": "acme",
                        "customer_id": 7,
                        "price": "0",
                        "note": None,
                    },
                }
            ]
        return []

    port, driver = port_with(counters(script))
    with as_tenant("acme"):
        order = await port.add(Order(tenant_id=None, customer_id=7))
    assert order.customer_id == 7
    # The key counter commits in its own transaction, then the add commits once.
    assert driver.commits == 2
    assert any("`CUSTOMER_ID`" in t and "CREATE" in t for t in cypher_of(driver))


async def test_a_ref_target_in_another_tenant_is_not_found():
    seen = []

    def script(cypher, params):
        seen.append(params)
        return []

    port, driver = port_with(counters(script))
    with as_tenant("acme"), pytest.raises(NotFound):
        await port.add(Order(tenant_id=None, customer_id=7))
    checks = [
        params for text, params in driver.statements if text.startswith("MATCH (t:")
    ]
    assert checks and all("acme" in params.values() for params in checks)


async def test_delete_restrict_refuses_before_any_write():
    def script(cypher, params):
        if cypher.startswith("MATCH (c)-[r]->(n)"):
            return [
                {
                    "child": "4:x:2",
                    "label": "port_neo_orders",
                    "on_delete": "restrict",
                    "field": "customer_id",
                    "props": {},
                }
            ]
        if "RETURN elementId(n) AS id" in cypher and "SET" not in cypher:
            return [{"id": "4:x:1"}]
        return []

    port, driver = port_with(script)
    with as_tenant("acme"), pytest.raises(Conflict, match="still in use"):
        await port.delete(Customer(id=1, tenant_id="acme", name="a", row_version=1))
    assert not any(t.startswith("MATCH (n) WHERE elementId") for t in cypher_of(driver))


async def test_delete_set_null_empties_the_child_property_then_deletes_the_node():
    def script(cypher, params):
        if cypher.startswith("MATCH (c)-[r]->(n)"):
            return [
                {
                    "child": "4:x:2",
                    "label": "port_neo_orders",
                    "on_delete": "set_null",
                    "field": "customer_id",
                    "props": {"tenant_id": "acme"},
                }
            ]
        if (
            cypher.startswith("MATCH (n:`port_neo_customers`)")
            and "RETURN elementId(n)" in cypher
        ):
            return [{"id": "4:x:1"}]
        return []

    port, driver = port_with(script)
    # Order is the child, so it must be known to this process.
    with as_tenant("acme"):
        await port.delete(Customer(id=1, tenant_id="acme", name="a", row_version=1))
    texts = cypher_of(driver)
    null_at = next(i for i, t in enumerate(texts) if "SET c.`customer_id` = null" in t)
    delete_at = next(
        i
        for i, t in enumerate(texts)
        if t == "MATCH (n) WHERE elementId(n) IN $ids DELETE n"
    )
    assert null_at < delete_at
    assert not any("DETACH" in t for t in texts)


async def test_delete_refuses_a_child_whose_model_is_not_loaded():
    def script(cypher, params):
        if cypher.startswith("MATCH (c)-[r]->(n)"):
            return [
                {
                    "child": "4:x:2",
                    "label": "unknown_table",
                    "on_delete": "cascade",
                    "field": "x",
                    "props": {},
                }
            ]
        if "RETURN elementId(n)" in cypher and cypher.startswith("MATCH (n:"):
            return [{"id": "4:x:1"}]
        return []

    port, _ = port_with(script)
    with as_tenant("acme"), pytest.raises(DatabaseError, match="not loaded"):
        await port.delete(Customer(id=1, tenant_id="acme", name="a", row_version=1))


# Transactions and errors.


async def test_a_transaction_commits_once_and_rolls_back_on_error():
    port, driver = port_with(lambda c, p: [])
    async with port.transaction():
        pass
    assert driver.commits == 1
    with pytest.raises(RuntimeError):
        async with port.transaction():
            raise RuntimeError("boom")
    assert driver.commits == 1
    assert driver.begun == 2


async def test_a_joined_block_that_fails_marks_the_outer_one_and_nothing_commits():
    port, driver = port_with(lambda c, p: [])
    with pytest.raises(DatabaseError, match="rolled back"):
        async with port.transaction():
            with pytest.raises(NotFound):
                async with port.transaction():
                    raise NotFound("inner")
    assert driver.commits == 0


async def test_a_joined_block_with_another_read_only_is_refused():
    port, _ = port_with(lambda c, p: [])
    with pytest.raises(DatabaseError, match="read_only"):
        async with port.transaction(), port.transaction(read_only=True):
            pass


async def test_a_stronger_isolation_is_refused():
    port, _ = port_with(lambda c, p: [])
    with pytest.raises(DatabaseError, match="read committed"):
        async with port.transaction(isolation="serializable"):
            pass


async def test_a_lost_commit_is_unavailable_and_not_retried():
    class IncompleteCommit(Exception):
        pass

    port, driver = port_with(
        counters(
            lambda c, p: [
                {
                    "id": "4:x:5",
                    "props": {
                        "id": 1,
                        "tenant_id": "acme",
                        "body": "a",
                        "row_version": 1,
                    },
                }
            ]
        )
    )
    driver.commit_error = IncompleteCommit("connection lost")
    with as_tenant("acme"), pytest.raises(Unavailable, match="unknown") as caught:
        await port.add(Note(tenant_id=None, body="a"))
    assert caught.value
    # The key counter committed in its own transaction. The add was not retried.
    assert driver.begun == 2


class Neo4jError(Exception):
    code = ""


class ConstraintError(Neo4jError):
    code = "Neo.ClientError.Schema.ConstraintValidationFailed"


class DeadlockError(Neo4jError):
    code = "Neo.TransientError.Transaction.DeadlockDetected"


async def test_a_unique_violation_is_a_conflict():
    port, _ = port_with(
        counters(
            lambda c, p: ConstraintError("taken") if c.startswith("CREATE") else []
        )
    )
    with as_tenant("acme"), pytest.raises(Conflict, match="exists already"):
        await port.add(Note(tenant_id=None, body="a"))


async def test_a_deadlock_is_retried_outside_a_transaction():
    calls = {"n": 0}

    def script(cypher, params):
        if cypher.startswith("CREATE"):
            calls["n"] += 1
            if calls["n"] == 1:
                return DeadlockError("deadlock")
            return [
                {
                    "id": "4:x:5",
                    "props": {
                        "id": 1,
                        "tenant_id": "acme",
                        "body": "a",
                        "row_version": 1,
                    },
                }
            ]
        return []

    port, driver = port_with(counters(script))
    with as_tenant("acme"):
        await port.add(Note(tenant_id=None, body="a"))
    assert driver.begun == 3


async def test_a_deadlock_inside_a_transaction_is_a_conflict_and_not_retried():
    def script(cypher, params):
        if cypher.startswith("CREATE"):
            return DeadlockError("deadlock")
        return []

    port, driver = port_with(counters(script))
    with as_tenant("acme"), pytest.raises(DatabaseError, match="rolled back"):
        async with port.transaction():
            with pytest.raises(Conflict, match="deadlock"):
                await port.add(Note(tenant_id=None, body="a"))
    # The failed statement marks the transaction, so it rolls back and nothing commits.
    assert driver.commits == 1  # only the key counter, which has its own transaction


async def test_the_driver_is_unreachable_is_unavailable():
    class ServiceUnavailable(Neo4jError):
        code = ""

    port, _ = port_with(
        lambda c, p: ServiceUnavailable("down") if c.startswith("MATCH") else []
    )
    with as_tenant("acme"), pytest.raises(Unavailable):
        await port.find(Note, 1)


async def test_sql_cache_and_lock_outside_a_transaction_are_refused():
    port, _ = port_with()
    with pytest.raises(DatabaseError, match="no SQL"):
        await port.sql(None)
    with pytest.raises(DatabaseError, match="no SQL"):
        await port.admin_sql(None)
    with as_tenant("acme"), pytest.raises(DatabaseError, match="cache"):
        await port.all(Note, cache="30s")
    with as_tenant("acme"), pytest.raises(DatabaseError, match="transaction"):
        await port.find(Note, 1, lock=True)


async def test_reach_needs_neo4j_on_the_other_databases():
    with pytest.raises(DatabaseError, match="needs Neo4j"):
        await Db.reach(
            None, Customer(id=1, tenant_id="acme", name="a", row_version=1), Order
        )


async def test_reach_is_bounded_tenant_checked_and_soft_delete_aware():
    port, _ = port_with(lambda c, p: [])
    with as_tenant("acme"), pytest.raises(NotFound):
        await port.reach(
            Customer(id=1, tenant_id="acme", name="a", row_version=1), Order, depth=2
        )
    port2, driver2 = port_with(
        lambda c, p: [{"found": 1}] if "count(s)" in c else [{"props": {"id": 2}}]
    )
    with as_tenant("acme"):
        found = await port2.reach(
            Customer(id=1, tenant_id="acme", name="a", row_version=1),
            Order,
            depth=2,
            limit=10,
        )
    route = driver2.statements[-1][0]
    assert "*1..2" in route
    assert "all(x IN nodes(route)" in route
    assert "x.`tenant_id` = $" in route
    assert found[0].id == 2
    with pytest.raises(Invalid):
        await port2.reach(
            Customer(id=1, tenant_id="acme", name="a", row_version=1), Order, depth=6
        )
    with pytest.raises(Invalid):
        await port2.reach(
            Customer(id=1, tenant_id="acme", name="a", row_version=1), Order, limit=0
        )


async def test_create_tables_makes_named_constraints_and_indexes_and_refuses_inside_a_transaction():
    port, driver = port_with()
    await port.create_tables(Customer, Order)
    text = "\n".join(driver.schema)
    assert "IS UNIQUE" in text
    assert "(n.`tenant_id`, n.`name`) IS UNIQUE" in text
    assert "vector2_counters_name" in text
    driver2 = FakeDriver()
    port2 = Neo4jPort(driver2, "neo4j", 10.0)
    async with port2.transaction():
        with pytest.raises(DatabaseError, match="inside a transaction"):
            await port2.create_tables(Customer)


def test_open_neo4j_without_its_driver_says_how_to_install(monkeypatch):
    import builtins

    from vector2.data.port.neo4j import open_neo4j

    real = builtins.__import__

    def fake(name, *args, **kwargs):
        if name == "neo4j":
            raise ImportError(name)
        return real(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", fake)
    settings = DatabaseSettings(
        name="neo4j", kind="neo4j", user="app", port=7687, tls="off"
    )

    async def attempt():
        async with open_neo4j(settings):
            pass

    import asyncio

    with pytest.raises(StartupError, match='pip install "vector2api\\[neo4j\\]"'):
        asyncio.run(attempt())


# Live: runs only with VECTOR_TEST_NEO4J.


def settings_from_url(url: str) -> DatabaseSettings:
    parts = urllib.parse.urlsplit(url)
    return DatabaseSettings(
        name=parts.path.lstrip("/") or "neo4j",
        kind="neo4j",
        user=urllib.parse.unquote(parts.username or ""),
        password=Secret(urllib.parse.unquote(parts.password))
        if parts.password
        else None,
        host=parts.hostname or "127.0.0.1",
        port=parts.port or 7687,
        tls="off",
    )


@pytest.mark.skipif(
    not URL, reason="set VECTOR_TEST_NEO4J to run against a Neo4j server"
)
async def test_neo4j_roundtrip_tenant_and_versions(tmp_path):
    async with open_db(settings_from_url(URL), tmp_path) as db:
        await db.create_tables(Note)
        with as_tenant("acme"):
            note = await db.add(Note(tenant_id=None, body="hello"))
            assert note.tenant_id == "acme"
            first = await db.get(Note, note.id)
            second = await db.get(Note, note.id)
            await db.update(first, state="done")
            with pytest.raises(Conflict, match="changed by somebody else"):
                await db.update(second, state="late")
        with as_tenant("globex"):
            assert await db.find(Note, note.id) is None


class Ticket(Model, table="port_neo_tickets", tenant=True):
    id: int = key()
    tenant_id: str
    order_id: Annotated[int, Ref(Order)]
    deleted_at: Deleted = None


async def _raw(settings: DatabaseSettings, statement: str, **params: Any) -> None:
    """Cypher the port would refuse to write, such as a link into another tenant."""
    from neo4j import AsyncGraphDatabase

    driver = AsyncGraphDatabase.driver(
        f"bolt://{settings.host}:{settings.port}",
        auth=(settings.user, settings.password.reveal()),
        encrypted=False,
    )
    try:
        async with driver.session(database=settings.name) as session:
            await session.run(statement, **params)
    finally:
        await driver.close()


@pytest.mark.skipif(
    not URL, reason="set VECTOR_TEST_NEO4J to run against a Neo4j server"
)
async def test_neo4j_reach_is_nearest_first_bounded_and_stays_in_the_tenant(tmp_path):
    settings = settings_from_url(URL)
    acme, other = f"acme{uuid.uuid4().hex[:8]}", f"other{uuid.uuid4().hex[:8]}"
    async with open_db(settings, tmp_path) as db:
        await db.create_tables(Customer, Order, Ticket)
        with as_tenant(acme):
            ann = await db.add(Customer(name=f"ann-{uuid.uuid4().hex}"))
            o1 = await db.add(Order(customer_id=ann.id))
            o2 = await db.add(Order(customer_id=ann.id))
            t1 = await db.add(Ticket(order_id=o1.id))
            t2 = await db.add(Ticket(order_id=o2.id))
            await db.delete(t2)
            tr = await db.add(Ticket(order_id=o1.id))
        with as_tenant(other):
            their = await db.add(Customer(name=f"their-{uuid.uuid4().hex}"))
            rogue = await db.add(Order(customer_id=their.id))
        # A rogue order of another tenant linked to Ann, and a ticket of acme behind it.
        await _raw(
            settings,
            "MATCH (r:port_neo_orders {id: $rogue}), (c:port_neo_customers {id: $ann}) "
            "CREATE (r)-[:CUSTOMER_ID {field: 'customer_id'}]->(c)",
            rogue=rogue.id,
            ann=ann.id,
        )
        await _raw(
            settings,
            "MATCH (t:port_neo_tickets {id: $tr})-[old:ORDER_ID]->(:port_neo_orders {id: $o1}), "
            "(r:port_neo_orders {id: $rogue}) "
            "DELETE old CREATE (t)-[:ORDER_ID {field: 'order_id'}]->(r)",
            tr=tr.id,
            o1=o1.id,
            rogue=rogue.id,
        )
        with as_tenant(acme):
            assert {row.id for row in await db.reach(ann, Order, depth=1)} == {
                o1.id,
                o2.id,
            }
            assert [row.id for row in await db.reach(ann, Ticket, depth=2)] == [t1.id]
            assert [row.id for row in await db.reach(t1, Order, depth=1)] == [o1.id]
            assert [row.id for row in await db.reach(t1, Order, depth=3)] == [
                o1.id,
                o2.id,
            ]
            assert len(await db.reach(t1, Order, depth=3, limit=1)) == 1


# Field rules: checked in Python, with the message PostgreSQL gives for a CHECK.


async def test_field_rules_refuse_add_before_anything_is_written():
    port, driver = port_with(counters(lambda c, p: []))
    with as_tenant("acme"):
        with pytest.raises(Invalid, match="qty: the value is not allowed"):
            await port.add(Limited(tenant_id=None, qty=11))
        with pytest.raises(Invalid, match="code"):
            await port.add(Limited(tenant_id=None, qty=1, code="abcd"))
    assert not any(text.startswith("CREATE (n:") for text, _ in driver.statements)


async def test_change_puts_the_rule_in_its_filter_and_explains_a_refusal():
    def script(cypher, params):
        if "SET n.`qty` = n.`qty` +" in cypher:
            return []
        if "properties(n) AS props" in cypher and "SET" not in cypher:
            return [{"props": {"id": 1, "tenant_id": "acme", "qty": 10, "code": "a"}}]
        return []

    port, driver = port_with(script)
    with as_tenant("acme"), pytest.raises(Invalid, match="qty"):
        await port.change(Limited, 1, Limited.qty.increment(1))
    change = next(
        text for text, _ in driver.statements if "SET n.`qty` = n.`qty` +" in text
    )
    # Range(0, 10): the value before a +1 must be at most 9, and at least -1.
    assert "n.`qty` <= $" in change and "n.`qty` >= $" in change


async def test_update_checks_the_new_value_before_it_writes():
    port, driver = port_with(lambda c, p: [])
    row = Limited(id=1, tenant_id="acme", qty=2, code="a")
    with as_tenant("acme"), pytest.raises(Invalid, match="code"):
        await port.update(row, code="toolong")
    assert not any(
        text.startswith("MATCH") and "SET" in text for text, _ in driver.statements
    )


async def test_the_counter_constraint_is_made_once_before_the_first_key():
    def script(cypher, params):
        if cypher.startswith("CREATE (n:"):
            return [
                {
                    "id": "4:x:5",
                    "props": {
                        "id": 1,
                        "tenant_id": "acme",
                        "body": "a",
                        "row_version": 1,
                    },
                }
            ]
        return []

    port, driver = port_with(counters(script))
    with as_tenant("acme"):
        await port.add(Note(tenant_id=None, body="a"))
        await port.add(Note(tenant_id=None, body="b"))
    assert driver.schema.count(_COUNTER_CONSTRAINT) == 1


def test_search_without_case_lowers_both_sides():
    params = _Params()
    text = condition(Note.body.icontains("50%_' x"), params)
    assert text == "toLower(n.`body`) CONTAINS toLower($p0)"
    assert params.values["p0"] == "50%_' x"
    assert condition(Note.body.istarts_with("a"), _Params()) == "toLower(n.`body`) STARTS WITH toLower($p0)"


def test_set_many_is_refused_in_one_sentence():
    import asyncio
    import inspect

    import vector2.data.port.neo4j as port

    adapter = next(cls for _, cls in inspect.getmembers(port, inspect.isclass)
                   if "set_many" in vars(cls) and cls.__module__ == port.__name__)
    with pytest.raises(DatabaseError, match="Neo4j has no set_many"):
        asyncio.run(adapter.set_many(None, None, None, {}))
