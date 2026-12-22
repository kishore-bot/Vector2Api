"""Independent GraphQL calls through real TLS and PostgreSQL."""

import asyncio
from dataclasses import dataclass

import pytest

from vector2 import App, Caller, Db, Model, StartupError, command, key, query, unit, unscoped
from vector2.config.settings import Config
from vector2.data.db import open_db
from test_batch import Orders, seed, statements


@dataclass
class Price:
    value: int


class GraphqlPrice(Model, tenant=True):
    id: int = key()
    tenant_id: str
    value: int


@unit
class Catalog:
    db: Db

    @query(allow="prices:read")
    async def price(self, number: int) -> Price:
        item = await self.db.get(GraphqlPrice, number)
        return Price(item.value)

    @command(allow="prices:write")
    async def revise(self, number: int, price: Price) -> Price:
        item = await self.db.get(GraphqlPrice, number)
        changed = await self.db.update(item, value=price.value)
        return Price(changed.value)


@pytest.mark.parametrize("method", ["GET", "POST"])
async def test_graphql_refuses_a_conflicting_route_at_startup(tls, method):
    route = query if method == "GET" else command

    @unit(path="/")
    class Gateway:
        @route(path="/graphql", public=True)
        def operation(self) -> int:
            return 1

    app = App(Gateway, config={"server": {"http_tcp": True, "graphql": True}})
    with pytest.raises(StartupError, match="/graphql"):
        async with app.serve(**tls.files):
            pytest.fail("The existing route was shadowed.")


async def test_graphql_tls_queries_mutations_permissions_and_limits(tls, database, statements):
    gql = pytest.importorskip("gql")
    transport = pytest.importorskip("gql.transport.requests")
    errors = pytest.importorskip("gql.transport.exceptions")
    await seed(database)
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(GraphqlPrice)
        with unscoped():
            await db.add(GraphqlPrice(id=1, tenant_id="blue", value=31))
            await db.add(GraphqlPrice(id=2, tenant_id="green", value=42))

    config = {"server": {"http_tcp": True, "graphql": True}, "database": database}
    tokens = {
        "reader-first": Caller("blue", "reader", ("prices:read",)),
        "writer-first": Caller("blue", "writer", ("prices:read", "prices:write")),
        "reader-second": Caller("green", "reader", ("prices:read",)),
    }
    async with App(Catalog, Orders, config=config, tokens=tokens).serve(**tls.files) as server:
        def sync_call(document, token=None):
            headers = {"authorization": f"Bearer {token}"} if token else {}
            client = gql.Client(transport=transport.RequestsHTTPTransport(
                url=f"https://localhost:{server.port}/graphql", verify=tls.cert,
                headers=headers, timeout=5, retries=0,
            ), fetch_schema_from_transport=False)
            return client.execute(gql.gql(document))

        async def client(document, token=None):
            return await asyncio.to_thread(sync_call, document, token)

        def refusal(code):
            return [{"message": code, "extensions": {"code": code}}]

        assert await client('{ Catalog_price(query_number: "1") { value } }', "reader-first") == {
            "Catalog_price": {"value": "31"},
        }
        assert await client('{ Catalog_price(query_number: "2") { value } }', "reader-second") == {
            "Catalog_price": {"value": "42"},
        }
        with pytest.raises(errors.TransportQueryError) as request:
            await client('{ Catalog_price(query_number: "2") { value } }', "reader-first")
        assert request.value.errors == refusal("E_NOT_FOUND")

        change = 'mutation { Catalog_revise(query_number: "1", body: {value: "56"}) { value } }'
        with pytest.raises(errors.TransportQueryError) as request:
            await client(change, "reader-first")
        assert request.value.errors == refusal("E_FORBIDDEN")
        assert await client(change, "writer-first") == {"Catalog_revise": {"value": "56"}}

        statements.clear()
        assert await client('{ Orders_sequential(query_n: "10") }') == {
            "Orders_sequential": [str(3 * n) for n in range(1, 11)],
        }
        assert len(statements) == 2
        statements.clear()
        invalid = [
            ("{ " + "nested { " * 9 + "field" + " }" * 10, "E_GRAPHQL_LIMIT"),
            ("{ " + " ".join(f"a{i}: Orders_sequential(query_n: 2)" for i in range(17)) + " }",
             "E_GRAPHQL_LIMIT"),
            ("{ Orders_sequential(query_n: 2) __schema { queryType { name } } }",
             "E_GRAPHQL_VALIDATION"),
        ]
        for document, code in invalid:
            # Send invalid declared queries through the independent HTTP client
            # even when the SDK would otherwise validate them locally.
            requests = pytest.importorskip("requests")
            response = await asyncio.to_thread(requests.post, f"https://localhost:{server.port}/graphql",
                                               json={"query": document}, verify=tls.cert, timeout=5)
            assert response.json() == {"errors": refusal(code)}
        assert not statements
