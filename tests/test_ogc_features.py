"""OGC API Features: tenant isolation, paging and bbox abuse, and opt-in exposure.

Most tests use a recording fake database that checks the tenant predicate and
the bound values. The PostGIS test at the end needs a real PostgreSQL server with
PostGIS and skips otherwise.
"""

import pytest

from vector2.core.errors import Invalid, NotFound, StartupError
from vector2.geo.types import GeometryError
from vector2.ogc import Exposure, OgcService, bbox_of, crs_of, limit_of, offset_of, ogc_unit
from vector2.ogc.params import CRS84, EPSG_4326


ROWS = [
    {"id": 1, "tenant_id": "blue", "geometry": '{"type":"Point","coordinates":[10.0,20.0]}', "properties": {"name": "A"}},
    {"id": 2, "tenant_id": "green", "geometry": '{"type":"Point","coordinates":[30.0,-40.0]}', "properties": {"name": "B"}},
    {"id": 3, "tenant_id": "blue", "geometry": None, "properties": {"name": "C"}},
]


class RecordingDb:
    """Answers the three shapes of statement that OgcService builds, and keeps them."""

    def __init__(self, rows):
        self.rows = rows
        self.statements = []

    async def sql(self, statement):
        self.statements.append(statement)
        text = "".join(statement.strings)
        tenant_at = next(i for i, s in enumerate(statement.strings[:-1]) if s.endswith('"tenant_id" = '))
        tenant = statement.values[tenant_at]
        found = [row for row in self.rows if row["tenant_id"] == tenant]
        if "count(*)" in text:
            return [{"n": len(found)}]
        if " AND \"id\" = " in text:
            feature = statement.values[-1]
            return [row for row in found if row["id"] == feature]
        limit = statement.values[-2]
        return found[:limit]


EXPOSURES = [
    Exposure("parks", table="parks", geometry="shape", title="City parks", properties=("name",)),
]


def service():
    return OgcService(EXPOSURES)


# Tenant isolation

async def test_items_only_return_the_callers_tenant():
    db = RecordingDb(ROWS)
    blue = await service().items(db, "blue", "parks")
    assert [f["id"] for f in blue["features"]] == [1, 3]
    green = await service().items(db, "green", "parks")
    assert [f["id"] for f in green["features"]] == [2]


async def test_tenant_predicate_is_a_bound_value_not_text():
    db = RecordingDb(ROWS)
    await service().items(db, "blue", "parks")
    statement = db.statements[-1]
    assert "blue" not in "".join(statement.strings)
    assert "blue" in statement.values


async def test_another_tenants_feature_is_not_found():
    db = RecordingDb(ROWS)
    with pytest.raises(NotFound):
        await service().item(db, "blue", "parks", "2")  # green's feature
    feature = await service().item(db, "green", "parks", "2")
    assert feature["properties"] == {"name": "B"}


async def test_missing_tenant_is_refused_before_sql():
    db = RecordingDb(ROWS)
    with pytest.raises(Invalid):
        await service().items(db, "  ", "parks")
    assert db.statements == []


# Feature ids

@pytest.mark.parametrize("feature_id", ["abc", "-1", "1.5", "", "99999999999999999999"])
async def test_bad_feature_ids_are_not_found_without_sql(feature_id):
    db = RecordingDb(ROWS)
    with pytest.raises(NotFound):
        await service().item(db, "blue", "parks", feature_id)
    assert db.statements == []


# Paging and limits

def test_limit_is_clamped_and_bad_values_refused():
    assert limit_of(10**9) == 1000
    assert limit_of(5) == 5
    for bad in (0, -3, "5", 2.0, None, True):
        with pytest.raises(Invalid):
            limit_of(bad)


def test_offset_bounds():
    assert offset_of(0) == 0
    for bad in (-1, 2_000_000, "1", 1.0):
        with pytest.raises(Invalid):
            offset_of(bad)


async def test_next_link_when_more_rows_exist():
    rows = [{"id": n, "tenant_id": "blue", "geometry": None, "properties": {}} for n in range(1, 13)]
    page = await service().items(RecordingDb(rows), "blue", "parks", limit=10)
    assert page["numberReturned"] == 10
    assert [link["rel"] for link in page["links"]] == ["self", "next"]
    assert page["links"][1]["href"].endswith("offset=10")


async def test_limit_abuse_is_capped_in_the_query():
    db = RecordingDb(ROWS)
    await service().items(db, "blue", "parks", limit=10**9)
    items_statement = db.statements[-2]  # the count query comes after it
    assert items_statement.values[-2] == 1001  # 1000 plus one to detect a next page


# bbox and crs

def test_bbox_accepts_four_or_six_numbers():
    box = bbox_of("13,52,14,53")
    assert (box.minx, box.maxy) == (13.0, 53.0)
    assert bbox_of("13,52,0,14,53,10").maxx == 14.0
    assert bbox_of(None) is None
    assert bbox_of("") is None


@pytest.mark.parametrize("text", [
    "1,2,3", "1,2,3,4,5", "a,b,c,d", "nan,0,1,1", "inf,0,1,1",
    "14,52,13,53",            # reversed x
    "13,52,14,53,10,5",        # reversed z
    "-200,0,1,1",              # longitude out of range
    "0,0,1,95",                # latitude out of range
    "0," * 120 + "0",          # longer than the limit
])
def test_bad_bbox_is_a_400(text):
    with pytest.raises(Invalid):
        bbox_of(text)


def test_crs_only_default_and_4326():
    crs_of(None)
    crs_of(CRS84)
    crs_of(EPSG_4326)
    with pytest.raises(Invalid):
        crs_of("http://www.opengis.net/def/crs/EPSG/0/3857")


async def test_items_pass_bbox_into_the_query():
    db = RecordingDb(ROWS)
    await service().items(db, "blue", "parks", bbox=bbox_of("13,52,14,53"))
    statement = db.statements[-2]  # the items query; the count query comes after it
    assert "&&" in "".join(statement.strings)
    assert 13.0 in statement.values and 53.0 in statement.values


# Opt-in exposure and documents

async def test_unlisted_collection_is_not_found():
    with pytest.raises(NotFound):
        await service().items(RecordingDb(ROWS), "blue", "users")
    with pytest.raises(NotFound):
        service().collection("users")


def test_exposure_names_are_checked():
    for kwargs in (
        {"collection": "Parks"},
        {"collection": "parks", "table": "parks; drop table x"},
        {"collection": "parks", "properties": ("name\"",)},
        {"collection": "parks", "tenant_column": "Tenant"},
    ):
        base = {"collection": "parks", "table": "parks", "geometry": "shape", "title": "P"}
        with pytest.raises(ValueError):
            Exposure(**(base | kwargs))


def test_duplicate_collections_are_refused():
    with pytest.raises(ValueError):
        OgcService(EXPOSURES + EXPOSURES)


def test_landing_conformance_and_collections_shapes():
    assert service().landing()["links"][0]["href"] == "/ogc"
    assert service().conformance()["conformsTo"] == [
        "http://www.opengis.net/spec/ogcapi-features-1/1.0/conf/core",
        "http://www.opengis.net/spec/ogcapi-features-1/1.0/conf/geojson",
    ]
    listed = service().collections()["collections"]
    assert [c["id"] for c in listed] == ["parks"]


def test_unit_plans_every_ogc_route():
    from ogc_fake_db import FakeOgcDb
    from vector2.core.graph import Graph
    from vector2.core.plan import compile_units

    paths = {op.path for op in compile_units(Graph([ogc_unit(EXPOSURES)], [FakeOgcDb([])]))}
    assert paths == {
        "/ogc",
        "/ogc/conformance",
        "/ogc/collections",
        "/ogc/collections/{collection}",
        "/ogc/collections/{collection}/items",
        "/ogc/collections/{collection}/items/{feature_id}",
    }


# Real PostgreSQL with PostGIS

async def test_real_database_keeps_tenants_apart(database):
    from vector2.config.settings import Config
    from vector2.data.db import open_db
    from vector2.geo.schema import extension_sql, postgis_available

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
        for row_id, tenant, x, y in [(1, "blue", 10.0, 20.0), (2, "green", 30.0, -40.0)]:
            await db._run(
                "INSERT INTO parks (id, tenant_id, name, shape) VALUES ($1, $2, 'p', ST_GeomFromEWKT($3))",
                [row_id, tenant, f"SRID=4326;POINT({x} {y})"])
        page = await OgcService(EXPOSURES).items(db, "blue", "parks", bbox=bbox_of("-180,-90,180,90"))
        assert [f["id"] for f in page["features"]] == [1]
        with pytest.raises(NotFound):
            await OgcService(EXPOSURES).item(db, "blue", "parks", "2")
