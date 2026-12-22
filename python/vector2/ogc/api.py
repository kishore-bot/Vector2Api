"""HTTP routes for OGC API Features. An app builds the unit with its own exposures.

    OgcFeatures = ogc_unit([Exposure("parks", table="parks", geometry="shape", title="Parks")])
    app = App(units=[OgcFeatures])

NOT WIRED YET: the framework accepts only typed JSON returns (`dict[str, ...]` with
fixed value types), so a bare `-> dict` handler makes App startup fail. `ogc_unit` therefore
raises StartupError until the response is a typed dataclass. Use `OgcService` directly until then.

Routes (all need the `ogc:read` permission): `/ogc`, `/ogc/conformance`,
`/ogc/collections`, `/ogc/collections/{collection}`,
`/ogc/collections/{collection}/items` and `/ogc/collections/{collection}/items/{feature_id}`.

Limitation: the response type is application/json. The framework cannot set a
Content-Type header per response yet, so the `application/geo+json` media type
and the GeoJSON conformance class are not advertised.
"""

from vector2.core.errors import Invalid, StartupError
from vector2.core.unit import Caller, query, unit
from vector2.data.db import Db
from vector2.ogc.params import bbox_of, crs_of
from vector2.ogc.service import OgcService

READ = "ogc:read"


def ogc_unit(exposures, *, path: str = "/ogc") -> type:
    """Build the OGC unit class for the given exposures. Not usable until typed responses exist."""
    raise StartupError(
        "OGC routes are not wired: the framework cannot return a bare dict yet. "
        "Serve OgcService from a typed response first"
    )
    service = OgcService(exposures)

    @unit(path=path)
    class OgcFeatures:
        db: Db

        @query(path="/", allow=READ)
        async def landing(self) -> dict:
            return service.landing()

        @query(path="/conformance", allow=READ)
        async def conformance(self) -> dict:
            return service.conformance()

        @query(path="/collections", allow=READ)
        async def collections(self) -> dict:
            return service.collections()

        @query(path="/collections/{collection}", allow=READ)
        async def collection(self, collection: str) -> dict:
            return service.collection(collection)

        @query(path="/collections/{collection}/items", allow=READ)
        async def items(self, caller: Caller, collection: str, bbox: str | None = None,
                        limit: int = 10, offset: int = 0, crs: str | None = None) -> dict:
            crs_of(crs)
            return await service.items(self.db, caller.tenant, collection, bbox=bbox_of(bbox),
                                       limit=limit, offset=offset)

        @query(path="/collections/{collection}/items/{feature_id}", allow=READ)
        async def item(self, caller: Caller, collection: str, feature_id: str) -> dict:
            if not feature_id:
                raise Invalid("feature id is required")
            return await service.item(self.db, caller.tenant, collection, feature_id)

    return OgcFeatures
