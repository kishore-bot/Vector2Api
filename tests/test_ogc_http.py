"""OGC API Features over the real HTTP/3 engine, with curl as an outside client.

Covers: off by default, Content-Type per answer (`application/geo+json` for features,
`application/json` for the other pages and `f=json`), numberMatched and numberReturned,
`next` links that keep the bbox, the bbox filter, tenant isolation, and the auth checks.

Needs PostgreSQL with PostGIS. Skips when PostGIS is missing.
"""

import asyncio
import json

import pytest

from test_engine_headers import call
from vector2 import App, Caller
from vector2.config.settings import Config
from vector2.data.db import open_db
from vector2.geo.schema import extension_sql, postgis_available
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
    (1, "blue", 10.0, 20.0, "north"),
    (2, "green", 10.0, 20.0, "green's park at the same spot"),
    (3, "blue", 10.5, 20.5, "south"),
    (5, "blue", 50.0, 50.0, "far"),
]


def _json(body: bytes):
    return json.loads(body)


async def _get(tls, port, path, token="blue"):
    status, headers, body = await call(tls, port, "GET", path, token=token)
    media = headers.get("content-type", [""])[0]
    return status, media, body


async def _seed(database):
    async with open_db(Config({"database": database}).database) as db:
        if not await postgis_available(db):
            pytest.skip("PostGIS is not available on this PostgreSQL server")
        try:
            await db._run(extension_sql(), [])
        except Exception as error:
            pytest.skip(f"PostGIS cannot be enabled: {error}")
        await db._run(
            "CREATE TABLE parks (id bigint PRIMARY KEY, tenant_id text NOT NULL, "
            "name text NOT NULL, shape geometry(Point, 4326))", [])
        for row_id, tenant, x, y, name in ROWS:
            await db._run(
                "INSERT INTO parks (id, tenant_id, name, shape) VALUES ($1, $2, $3, ST_GeomFromEWKT($4))",
                [row_id, tenant, name, f"SRID=4326;POINT({x} {y})"])


async def test_ogc_is_off_by_default(database, tls):
    config = {"database": database}
    await _seed(database)
    app = App(ogc_unit(EXPOSURES), config=config, tokens=TOKENS)
    async with asyncio.timeout(60), app.serve(**tls.files) as server:
        status, _, _ = await _get(tls, server.port, "/ogc")
        assert status == 404
        status, _, _ = await _get(tls, server.port, "/ogc/collections/parks/items")
        assert status == 404


async def test_landing_conformance_and_collections(database, tls):
    config = {"database": database, "ogc": {"enabled": True}}
    await _seed(database)
    app = App(ogc_unit(EXPOSURES), config=config, tokens=TOKENS)
    async with asyncio.timeout(60), app.serve(**tls.files) as server:
        status, media, body = await _get(tls, server.port, "/ogc")
        assert (status, media) == (200, JSON)
        landing = _json(body)
        rels = {link["rel"]: link for link in landing["links"]}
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


async def test_items_are_geojson_and_follow_paging_links(database, tls):
    config = {"database": database, "ogc": {"enabled": True}}
    await _seed(database)
    app = App(ogc_unit(EXPOSURES), config=config, tokens=TOKENS)
    async with asyncio.timeout(60), app.serve(**tls.files) as server:
        status, media, body = await _get(tls, server.port, "/ogc/collections/parks/items")
        assert (status, media) == (200, GEO)
        page = _json(body)
        assert page["type"] == "FeatureCollection"
        assert [f["id"] for f in page["features"]] == [1, 3, 5]
        assert page["numberMatched"] == 3 and page["numberReturned"] == 3
        assert [link["rel"] for link in page["links"]] == ["self"]

        status, media, body = await _get(tls, server.port, "/ogc/collections/parks/items?f=json")
        assert media == JSON

        # Paging: limit=1 gives a next link, and following it gives the next feature.
        status, _, body = await _get(tls, server.port, "/ogc/collections/parks/items?limit=1")
        page = _json(body)
        assert page["numberReturned"] == 1 and page["numberMatched"] == 3
        next_href = next(link["href"] for link in page["links"] if link["rel"] == "next")
        assert next_href.endswith("limit=1&offset=1")
        status, _, body = await _get(tls, server.port, next_href)
        assert [f["id"] for f in _json(body)["features"]] == [3]


async def test_bbox_filters_and_the_next_link_keeps_it(database, tls):
    config = {"database": database, "ogc": {"enabled": True}}
    await _seed(database)
    app = App(ogc_unit(EXPOSURES), config=config, tokens=TOKENS)
    async with asyncio.timeout(60), app.serve(**tls.files) as server:
        path = "/ogc/collections/parks/items?bbox=9,19,11,21&limit=1"
        status, _, body = await _get(tls, server.port, path)
        assert status == 200
        page = _json(body)
        assert page["numberMatched"] == 2, "green's feature at the same spot must not count"
        assert [f["id"] for f in page["features"]] == [1]
        next_href = next(link["href"] for link in page["links"] if link["rel"] == "next")
        assert "bbox=9%2C19%2C11%2C21" in next_href or "bbox=9,19,11,21" in next_href
        status, _, body = await _get(tls, server.port, next_href)
        assert [f["id"] for f in _json(body)["features"]] == [3]

        status, _, body = await _get(tls, server.port, "/ogc/collections/parks/items?bbox=9,19,11,21&f=json")
        assert [f["id"] for f in _json(body)["features"]] == [1, 3]


async def test_single_feature_and_tenant_isolation(database, tls):
    config = {"database": database, "ogc": {"enabled": True}}
    await _seed(database)
    app = App(ogc_unit(EXPOSURES), config=config, tokens=TOKENS)
    async with asyncio.timeout(60), app.serve(**tls.files) as server:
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


async def test_bad_input_and_auth(database, tls):
    config = {"database": database, "ogc": {"enabled": True}}
    await _seed(database)
    app = App(ogc_unit(EXPOSURES), config=config, tokens=TOKENS)
    async with asyncio.timeout(60), app.serve(**tls.files) as server:
        items = "/ogc/collections/parks/items"
        assert (await _get(tls, server.port, f"{items}?bbox=14,52,13,53"))[0] == 400
        assert (await _get(tls, server.port, f"{items}?bbox=1,2,3"))[0] == 400
        assert (await _get(tls, server.port, f"{items}?f=html"))[0] == 400
        assert (await _get(tls, server.port, f"{items}?limit=0"))[0] == 400
        assert (await _get(tls, server.port, f"{items}?crs=http://www.opengis.net/def/crs/EPSG/0/3857"))[0] == 400
        assert (await _get(tls, server.port, "/ogc/conformance?f=geojson"))[0] == 400
        assert (await _get(tls, server.port, items, token="no-read"))[0] == 403
        assert (await _get(tls, server.port, items, token=None))[0] == 401
