"""OGC API Features over the real HTTP/3 engine, with curl as an outside client.

Covers: off by default, Content-Type per answer (`application/geo+json` for features,
`application/json` for the other pages and `f=json`), numberMatched and numberReturned,
`next` links that keep the bbox, the bbox filter, tenant isolation, and the auth checks.

The database is `FakeOgcDb` (tests/ogc_fake_db.py), so these tests need no PostgreSQL.
The SQL itself runs only in tests/test_ogc_features.py, against PostGIS, and skips without it.
"""

import asyncio
import json

import pytest

from ogc_fake_db import FakeOgcDb
from test_engine_headers import call
from vector2 import App, Caller
from vector2.ogc import Exposure, ogc_unit

GEO = "application/geo+json"
JSON = "application/json"
TOKENS = {
    "blue": Caller("blue", "alice", ("ogc:read",)),
    "green": Caller("green", "bob", ("ogc:read",)),
    "no-read": Caller("blue", "carol", ()),
}
EXPOSURES = [Exposure("parks", table="parks", geometry="shape", title="City parks", properties=("name",))]
ROWS = [
    {"id": 1, "tenant_id": "blue", "geometry": '{"type":"Point","coordinates":[10.0,20.0]}', "properties": {"name": "north"}},
    {"id": 2, "tenant_id": "green", "geometry": '{"type":"Point","coordinates":[10.0,20.0]}', "properties": {"name": "green's park at the same spot"}},
    {"id": 3, "tenant_id": "blue", "geometry": '{"type":"Point","coordinates":[10.5,20.5]}', "properties": {"name": "south"}},
    {"id": 5, "tenant_id": "blue", "geometry": '{"type":"Point","coordinates":[50.0,50.0]}', "properties": {"name": "far"}},
]


def _json(body: bytes):
    return json.loads(body)


async def _get(tls, port, path, token="blue"):
    status, headers, body = await call(tls, port, "GET", path, token=token)
    media = headers.get("content-type", [""])[0]
    return status, media, body


def _app(enabled=True, rows=ROWS):
    return App(ogc_unit(EXPOSURES, enabled=enabled), config={}, tokens=TOKENS, provide=[FakeOgcDb(rows)])


async def test_ogc_is_off_by_default(tls):
    async with asyncio.timeout(60), _app(enabled=False).serve(**tls.files) as server:
        assert (await _get(tls, server.port, "/ogc"))[0] == 404
        assert (await _get(tls, server.port, "/ogc/collections/parks/items"))[0] == 404


async def test_landing_conformance_and_collections(tls):
    async with asyncio.timeout(60), _app().serve(**tls.files) as server:
        status, media, body = await _get(tls, server.port, "/ogc")
        assert (status, media) == (200, JSON)
        rels = {link["rel"]: link for link in _json(body)["links"]}
        assert rels["self"]["href"] == "/ogc" and rels["conformance"]["type"] == JSON
        assert rels["data"]["href"] == "/ogc/collections"

        status, media, body = await _get(tls, server.port, "/ogc/conformance")
        assert media == JSON
        assert "http://www.opengis.net/spec/ogcapi-features-1/1.0/conf/geojson" in _json(body)["conformsTo"]

        status, media, body = await _get(tls, server.port, "/ogc/collections")
        assert (status, media) == (200, JSON)
        assert [c["id"] for c in _json(body)["collections"]] == ["parks"]

        status, media, body = await _get(tls, server.port, "/ogc/collections/parks")
        assert (status, media) == (200, JSON)
        assert _json(body)["itemType"] == "feature"
        assert (await _get(tls, server.port, "/ogc/collections/roads"))[0] == 404


async def test_items_are_geojson_and_follow_paging_links(tls):
    async with asyncio.timeout(60), _app().serve(**tls.files) as server:
        status, media, body = await _get(tls, server.port, "/ogc/collections/parks/items")
        assert (status, media) == (200, GEO)
        page = _json(body)
        assert page["type"] == "FeatureCollection"
        assert [f["id"] for f in page["features"]] == [1, 3, 5]
        assert page["numberMatched"] == 3 and page["numberReturned"] == 3
        assert [link["rel"] for link in page["links"]] == ["self"]

        status, media, _ = await _get(tls, server.port, "/ogc/collections/parks/items?f=json")
        assert media == JSON

        # Paging: limit=1 gives a next link, and following it gives the next feature.
        status, _, body = await _get(tls, server.port, "/ogc/collections/parks/items?limit=1")
        page = _json(body)
        assert page["numberReturned"] == 1 and page["numberMatched"] == 3
        next_href = next(link["href"] for link in page["links"] if link["rel"] == "next")
        assert next_href.endswith("limit=1&offset=1")
        status, _, body = await _get(tls, server.port, next_href)
        assert [f["id"] for f in _json(body)["features"]] == [3]


async def test_bbox_filters_and_the_next_link_keeps_it(tls):
    async with asyncio.timeout(60), _app().serve(**tls.files) as server:
        path = "/ogc/collections/parks/items?bbox=9,19,11,21&limit=1"
        status, _, body = await _get(tls, server.port, path)
        assert status == 200
        page = _json(body)
        assert page["numberMatched"] == 2, "green's feature at the same spot must not count"
        assert [f["id"] for f in page["features"]] == [1]
        next_href = next(link["href"] for link in page["links"] if link["rel"] == "next")
        assert "bbox=9%2C19%2C11%2C21" in next_href
        status, _, body = await _get(tls, server.port, next_href)
        assert [f["id"] for f in _json(body)["features"]] == [3]

        status, _, body = await _get(tls, server.port, "/ogc/collections/parks/items?bbox=9,19,11,21&f=json")
        assert [f["id"] for f in _json(body)["features"]] == [1, 3]


async def test_single_feature_and_tenant_isolation(tls):
    async with asyncio.timeout(60), _app().serve(**tls.files) as server:
        status, media, body = await _get(tls, server.port, "/ogc/collections/parks/items/1")
        assert (status, media) == (200, GEO)
        feature = _json(body)
        assert feature["id"] == 1 and feature["properties"] == {"name": "north"}
        assert feature["geometry"]["type"] == "Point"
        assert {link["rel"] for link in feature["links"]} == {"self", "collection"}

        status, media, _ = await _get(tls, server.port, "/ogc/collections/parks/items/1?f=json")
        assert media == JSON

        # Green sees only its own feature. Blue's features are 404 for green, and the reverse.
        status, _, body = await _get(tls, server.port, "/ogc/collections/parks/items", token="green")
        assert [f["id"] for f in _json(body)["features"]] == [2]
        assert (await _get(tls, server.port, "/ogc/collections/parks/items/1", token="green"))[0] == 404
        assert (await _get(tls, server.port, "/ogc/collections/parks/items/2"))[0] == 404
        assert (await _get(tls, server.port, "/ogc/collections/parks/items/2", token="green"))[0] == 200


async def test_bad_input_and_auth(tls):
    async with asyncio.timeout(60), _app().serve(**tls.files) as server:
        items = "/ogc/collections/parks/items"
        assert (await _get(tls, server.port, f"{items}?bbox=14,52,13,53"))[0] == 400
        assert (await _get(tls, server.port, f"{items}?bbox=1,2,3"))[0] == 400
        assert (await _get(tls, server.port, f"{items}?f=html"))[0] == 400
        assert (await _get(tls, server.port, f"{items}?limit=0"))[0] == 400
        assert (await _get(tls, server.port, f"{items}?crs=http://www.opengis.net/def/crs/EPSG/0/3857"))[0] == 400
        assert (await _get(tls, server.port, "/ogc/conformance?f=geojson"))[0] == 400
        assert (await _get(tls, server.port, items, token="no-read"))[0] == 403
        assert (await _get(tls, server.port, items, token=None))[0] == 401


@pytest.mark.xfail(strict=True, reason="core defect: a Db made from [database] is not in the graph value table when a query injects it (KeyError in Graph.bind)")
async def test_an_apps_own_database_reaches_a_query(database, tls):
    """No Db is provided, so the graph makes the one from [database]. A query that asks for Db must get it."""
    from vector2 import Inject, query, unit
    from vector2.data.db import Db

    @unit(path="/probe")
    class Probe:
        @query(public=True)
        async def one(self, db: Inject[Db]) -> int:
            rows = await db.sql(t"SELECT 1 AS n")
            return rows[0]["n"]

    app = App(Probe, config={"database": database}, tokens={})
    async with asyncio.timeout(60), app.serve(**tls.files) as server:
        status, _, body = await _get(tls, server.port, "/probe/one", token=None)
        assert status == 200, body
        assert body == b"1"
