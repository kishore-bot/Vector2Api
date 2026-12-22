"""The OGC unit plans its typed routes. Items and item stay unwired (GeoJSON needs a free-form dict)."""

from vector2.core.graph import Graph
from vector2.core.plan import compile_units
from vector2.ogc import Exposure, ogc_unit
from vector2.ogc.api import CollectionInfo, Collections, Conformance, Landing, Link


def plan(*units):
    return compile_units(Graph(units, ()))


def test_ogc_routes_plan_with_their_paths():
    unit_cls = ogc_unit([Exposure("parks", table="parks", geometry="shape", title="Parks")])
    paths = {op.path for op in plan(unit_cls)}
    assert paths == {
        "/ogc",
        "/ogc/conformance",
        "/ogc/collections",
        "/ogc/collections/{collection}",
    }


def test_ogc_responses_are_typed_dataclasses():
    link = Link(href="/ogc", rel="self", type="application/json")
    assert Landing(title="t", description="d", links=[link]).links == [link]
    assert Conformance(conformsTo=["x"]).conformsTo == ["x"]
    info = CollectionInfo(id="parks", title="Parks", itemType="feature")
    assert Collections(collections=[info]).collections == [info]
