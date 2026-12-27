# Maps: `geo`

The module `geo` keeps shapes (points, lines, polygons) in PostGIS on your own
tables, asks them with a few words, and can serve them as OGC API Features
(part 1, read only). It needs PostgreSQL with PostGIS; with anything else the
app does not start.

State: `trial`.

## Set it up

```bash
vector2 install postgres --from dist
vector2 install geo --from dist
```

```toml
[modules]
use = ["db", "postgres", "geo"]

[db]                  # as for every PostgreSQL app, see database.md
kind = "postgres"

[geo]
ogc = "/ogc"          # only when you want OGC API Features

[geo.parks]
kind = "geo"
table = "parks"       # the table of your model
column = "shape"      # added by `vector2 migrate`; not a field of the model
shape = "point"       # "point", "line" or "polygon"
properties = ["name"]
publish = true        # a collection of OGC API Features
allow = "parks:read"  # without it: any signed-in caller
```

```python
class Park(Model, tenant=True):
    id: int = key()
    tenant_id: str
    name: str
```

Then `vector2 migrate`. It enables the extension `postgis`, adds the column and
two indexes. A database user that may not create extensions needs an
administrator to run `CREATE EXTENSION postgis` once.

| Key of a layer | Default | Meaning |
| --- | --- | --- |
| `table`, `column`, `shape` | required | where the shapes are and what they are |
| `srid` | `4326` | the reference system of the column |
| `key`, `key_type` | `id`, `int` | the key column; `int`, `uuid` or `text` |
| `tenant` | `tenant_id` | the column of the tenant; every table needs one |
| `deleted` | none | the column of your `Deleted` field |
| `time` | none | the column that `datetime` asks |
| `properties` | none | the only columns that OGC shows, at most 50 |
| `title` | the name | the title of the collection |
| `publish`, `allow` | `false`, none | the OGC collection and who may read it |

`[geo]` itself: `database` (the entry of `[db]`), `ogc`, `title`, `page` (10
items without `limit`), `most` (1000, the most rows of an answer), `points`
(10000, the most points of a shape you give), `box` (360, the widest and highest
`bbox` in degrees). There are at most 20 layers. A statement has the time limit
of the database.

## Shapes

`Point`, `Line` and `Polygon` of `vector2.geo` are GeoJSON (RFC 7946) in WGS 84:
**longitude first, then latitude**. The module checks them when they reach it:
finite numbers in range, no altitude, a line of 2 points or more, closed rings
of 4 points or more. Every answer is in WGS 84, also for another `srid`.

## Words

```python
@unit
class Parks:
    geo: Geo

    @command
    async def place(self, park: int, lon: float, lat: float) -> bool:
        return await self.geo.put("parks", park, Point.at(lon, lat))
```

| Word | Gives |
| --- | --- |
| `put(layer, key, shape)` | sets the shape of a row that is there; `None` clears it |
| `get(layer, key)` | the shape, or `None` |
| `near(layer, point, metres=None, limit=10)` | the closest first, with the metres |
| `inside(layer, polygon, limit=100)` | rows in the polygon, its edge counted |
| `intersects(layer, shape, limit=100)` | rows that share a point with the shape |
| `touches(layer, shape, limit=100)` | rows that meet it at the edge only |

A word gives `Found(id, metres, shape)`: `id` is the key as text. Load the rest
of the row with `@db`. Build your own answer class for a route.

A word works on the rows of the caller's tenant only, and in a `@command` it
joins its transaction. It is your own code calling: the `allow` of the route or
job that calls it says who may, not the `allow` of the layer.

## OGC API Features

Under `[geo] ogc`: the landing page, `/api` (OpenAPI 3.0), `/conformance`,
`/collections`, `/collections/{name}`, `/collections/{name}/items` and
`/collections/{name}/items/{key}`. Only layers with `publish = true` are there,
and a caller sees only those whose `allow` they hold. The conformance classes
are `core` and `geojson`.

- Every request needs a signed-in caller of a tenant. A collection cannot be
  `public`, and takes no `guards` or `rate` of its own: the module allows 600
  requests a minute for each client. The start refuses those keys.
- `items` takes `limit`, `bbox` (also across the antimeridian), `datetime`,
  and `after`. A `limit` over `most` is lowered to it. Any other parameter is
  refused with 400. Features are always `application/geo+json`.
- A row without a shape matches every `bbox`, and one without a time every
  `datetime`, as the standard says.
- Pages follow the key: `next` links hold `after`. There is no `numberMatched`.

## What the module cannot do for you

- **`only`:** a table with a rule of `only` cannot be a layer. The statements of
  a module take no condition, so the start stops and names the table.
- **Soft delete:** set `deleted`. The start refuses a table with `deleted_at`
  and no `deleted`; a `Deleted` field of another name cannot be seen, so name it.
- Do not list an `Encrypted` field in `properties`: it would show the sealed
  text.
- A polygon that crosses itself passes the checks, and PostGIS may then refuse
  searches that meet it.
- A word or a page clears the `@cached` answers of its table, even when it only
  reads ([database.md](database.md#the-cache)).
- No CRS other than CRS84 (part 2), no filters (part 3), no writes through OGC,
  no HTML pages.

## Not proven yet

The code compiles and its tests are written; they have not run, and no request
has met a real PostGIS.

`Point`, `Line` and `Polygon` are dataclasses of lists, so a request body or an
answer may hold one of them. A union of two of them (`Shape`, and so `Found`)
cannot be in a body or an answer: two JSON objects in one union are refused at
the start.
