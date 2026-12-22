"""The OGC unit plans its routes, and each one is a query that answers a Reply."""

import inspect

from ogc_fake_db import FakeOgcDb
from vector2.core.graph import Graph
from vector2.core.plan import compile_units
from vector2.core.reply import Reply
from vector2.ogc import Exposure, OgcSettings, ogc_unit


def plan(*units):
    return compile_units(Graph(units, [FakeOgcDb([])]))


def test_ogc_routes_plan_with_their_paths():
    unit_cls = ogc_unit([Exposure("parks", table="parks", geometry="shape", title="Parks")])
    paths = {op.path for op in plan(unit_cls)}
    assert paths == {
        "/ogc",
        "/ogc/conformance",
        "/ogc/collections",
        "/ogc/collections/{collection}",
        "/ogc/collections/{collection}/items",
        "/ogc/collections/{collection}/items/{feature_id}",
    }


def test_every_ogc_route_returns_a_reply_and_is_opt_in():
    unit_cls = ogc_unit([Exposure("parks", table="parks", geometry="shape", title="Parks")])
    for name in ("landing", "conformance", "collections", "collection", "items", "item"):
        method = getattr(unit_cls, name)
        assert inspect.signature(method).return_annotation is Reply, name
        assert "ogc" in inspect.signature(method).parameters, name
    assert OgcSettings().enabled is False
