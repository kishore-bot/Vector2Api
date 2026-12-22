"""HTTP routes for OGC API Features. An app builds the unit with its own exposures.

    OgcFeatures = ogc_unit([Exposure("parks", table="parks", geometry="shape", title="Parks")],
                           enabled=True)
    app = App(OgcFeatures)

Routes (all need the `ogc:read` permission):

- `/ogc`, `/ogc/conformance`, `/ogc/collections`, `/ogc/collections/{collection}`
- `/ogc/collections/{collection}/items`: `bbox`, `limit`, `offset`, `crs`, `f`
- `/ogc/collections/{collection}/items/{feature_id}`: `crs`, `f`

Opt-in: `enabled` is False by default, and then every route answers 404. The app
decides it. A `[ogc]` section of vector.toml is not read: a settings class injected
into a handler's parameters is not in the graph's value table when the routes are
compiled, so the flag is a Python argument for now.

Each answer is a `Reply` with its own Content-Type. Features are
`application/geo+json` unless `f=json` asks for `application/json`. The other
pages are `application/json`. The `f` query parameter picks the format; the
Accept header is not read yet.

The tenant comes from the verified caller only, never from the URL or query.
"""

import json

from vector2.core.errors import Invalid, NotFound
from vector2.core.reply import Reply
from vector2.core.unit import Caller, Inject, query, unit
from vector2.data.db import Db
from vector2.ogc.params import bbox_of, crs_of
from vector2.ogc.service import OgcService

READ = "ogc:read"
MEDIA_JSON = "application/json"
MEDIA_GEO = "application/geo+json"


def _on(enabled: bool) -> None:
    if not enabled:
        raise NotFound("OGC API Features is off for this app")


def _media(f: str | None, default: str) -> str:
    """The Content-Type for the `f` query value, or the default when it is absent."""
    if f is None:
        return default
    if f in ("json", MEDIA_JSON):
        return MEDIA_JSON
    if f in ("geojson", MEDIA_GEO):
        return MEDIA_GEO
    raise Invalid("f must be json or geojson")


def _json_only(f: str | None) -> None:
    if _media(f, MEDIA_JSON) != MEDIA_JSON:
        raise Invalid("this page is only available as application/json")


def _answer(value: dict, media: str) -> Reply:
    body = json.dumps(value, separators=(",", ":"), allow_nan=False).encode("utf-8")
    return Reply(200, (("content-type", media),), body)


def ogc_unit(exposures, *, path: str = "/ogc", enabled: bool = False) -> type:
    """Build the OGC unit class. Its routes answer 404 unless `enabled` is True."""
    service = OgcService(exposures)
    on = bool(enabled)

    @unit(path=path)
    class OgcFeatures:
        @query(path="/", allow=READ)
        def landing(self, f: str | None = None) -> Reply:
            _on(on)
            _json_only(f)
            return _answer(service.landing(), MEDIA_JSON)

        @query(path="/conformance", allow=READ)
        def conformance(self, f: str | None = None) -> Reply:
            _on(on)
            _json_only(f)
            return _answer(service.conformance(), MEDIA_JSON)

        @query(path="/collections", allow=READ)
        def collections(self, f: str | None = None) -> Reply:
            _on(on)
            _json_only(f)
            return _answer(service.collections(), MEDIA_JSON)

        @query(path="/collections/{collection}", allow=READ)
        def collection(self, collection: str, f: str | None = None) -> Reply:
            _on(on)
            _json_only(f)
            return _answer(service.collection(collection), MEDIA_JSON)

        @query(path="/collections/{collection}/items", allow=READ)
        async def items(self, collection: str, caller: Caller, db: Inject[Db],
                        bbox: str | None = None, limit: int = 10, offset: int = 0,
                        crs: str | None = None, f: str | None = None) -> Reply:
            _on(on)
            crs_of(crs)
            media = _media(f, MEDIA_GEO)
            page = await service.items(db, caller.tenant, collection, bbox=bbox_of(bbox), limit=limit,
                                       offset=offset, keep={"bbox": bbox, "f": f})
            return _answer(page, media)

        @query(path="/collections/{collection}/items/{feature_id}", allow=READ)
        async def item(self, collection: str, feature_id: str, caller: Caller, db: Inject[Db],
                       crs: str | None = None, f: str | None = None) -> Reply:
            _on(on)
            crs_of(crs)
            media = _media(f, MEDIA_GEO)
            feature = await service.item(db, caller.tenant, collection, feature_id, keep={"f": f})
            return _answer(feature, media)

    return OgcFeatures
