"""HTTP routes for OGC API Features. An app builds the unit with its own exposures.

    OgcFeatures = ogc_unit([Exposure("parks", table="parks", geometry="shape", title="Parks")])
    app = App(OgcFeatures)

Routes (all need the `ogc:read` permission): `/ogc`, `/ogc/conformance`,
`/ogc/collections` and `/ogc/collections/{collection}`.

NOT WIRED YET: `/ogc/collections/{collection}/items` and `.../items/{feature_id}`. A GeoJSON
Feature has free-form `properties`, and the framework accepts only typed dataclass returns
(no dict, Any or raw JSON), so those two routes stay on `OgcService` until a typed or raw
JSON response exists. The features need the same tenant-scoped SQL as before.

Limitation: the response type is application/json. The framework cannot set a
Content-Type header per response yet, so the `application/geo+json` media type
and the GeoJSON conformance class are not advertised.
"""

from dataclasses import dataclass, field

from vector2.core.unit import query, unit
from vector2.ogc.service import OgcService

READ = "ogc:read"


@dataclass(frozen=True, slots=True)
class Link:
    href: str
    rel: str
    type: str
    title: str = ""


@dataclass(frozen=True, slots=True)
class Landing:
    title: str
    description: str
    links: list[Link] = field(default_factory=list)


@dataclass(frozen=True, slots=True)
class Conformance:
    conformsTo: list[str] = field(default_factory=list)


@dataclass(frozen=True, slots=True)
class CollectionInfo:
    id: str
    title: str
    itemType: str
    crs: list[str] = field(default_factory=list)
    links: list[Link] = field(default_factory=list)


@dataclass(frozen=True, slots=True)
class Collections:
    collections: list[CollectionInfo] = field(default_factory=list)
    links: list[Link] = field(default_factory=list)


def _links(items: list[dict]) -> list[Link]:
    return [Link(**item) for item in items]


def ogc_unit(exposures, *, path: str = "/ogc") -> type:
    """Build the OGC unit class for the given exposures (landing, conformance, collections)."""
    service = OgcService(exposures)

    @unit(path=path)
    class OgcFeatures:
        @query(path="/", allow=READ)
        def landing(self) -> Landing:
            page = service.landing()
            return Landing(title=page["title"], description=page["description"],
                           links=_links(page["links"]))

        @query(path="/conformance", allow=READ)
        def conformance(self) -> Conformance:
            return Conformance(conformsTo=service.conformance()["conformsTo"])

        @query(path="/collections", allow=READ)
        def collections(self) -> Collections:
            names = service.collections()
            return Collections(
                collections=[_info(service.collection(item["id"])) for item in names["collections"]],
                links=_links(names["links"]),
            )

        @query(path="/collections/{collection}", allow=READ)
        def collection(self, collection: str) -> CollectionInfo:
            return _info(service.collection(collection))

    return OgcFeatures


def _info(item: dict) -> CollectionInfo:
    return CollectionInfo(id=item["id"], title=item["title"], itemType=item["itemType"],
                          crs=list(item["crs"]), links=_links(item["links"]))
