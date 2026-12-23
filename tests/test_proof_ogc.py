"""P56 proof: the OGC client `owslib` reads our OGC API Features landing, conformance and collections.

Runs through the HTTP/3 engine and the HTTPS front (tests/proof/h3_proxy.py). Needs the `proof` extra
(owslib 0.36.0). Items routes need PostGIS, which another proof covers; they are not tested here.
"""

import asyncio
import sys
from pathlib import Path

import pytest
from vector2.core.osfs import selector_loop_factory

owslib_features = pytest.importorskip("owslib.ogcapi.features", reason="install the proof extra (owslib)")

sys.path.insert(0, str(Path(__file__).parent / "proof"))
from h3_proxy import curl_with_http3, fronted  # noqa: E402

from vector2 import App, Caller  # noqa: E402
from vector2.ogc.api import ogc_unit  # noqa: E402
from vector2.ogc.service import Exposure  # noqa: E402

pytestmark = pytest.mark.skipif(not curl_with_http3(), reason="curl with HTTP/3 is needed to reach the engine")

TOKEN = "p56-proof-token"


def _app_factory(database):
    """The app for the front. It needs a database for its items route, which these checks never call."""

    def make_app(base):
        exposures = [Exposure("parks", table="parks", geometry="shape", title="Parks")]
        return App(ogc_unit(exposures, enabled=True), config={"database": database},
                   tokens={TOKEN: Caller("proof", "alice", ("ogc:read",))})

    return make_app


def test_owslib_reads_landing_conformance_and_collections(database):
    async def scenario():
        async with await fronted(_app_factory(database)) as (base, cert):
            # owslib uses requests, which reads REQUESTS_CA_BUNDLE (set by the front helper).
            def client_calls():
                features = owslib_features.Features(f"{base}/ogc", headers={"authorization": f"Bearer {TOKEN}"})
                conformance = features.conformance()
                collections = features.collections()
                parks = features.collection("parks")
                return conformance, collections, parks

            return await asyncio.to_thread(client_calls)

    conformance, collections, parks = asyncio.run(scenario(), loop_factory=selector_loop_factory())
    assert "http://www.opengis.net/spec/ogcapi-features-1/1.0/conf/core" in conformance["conformsTo"]
    names = [c["id"] for c in collections["collections"]]
    assert names == ["parks"]
    assert parks["id"] == "parks"
    assert parks["title"] == "Parks"
