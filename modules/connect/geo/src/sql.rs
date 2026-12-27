//! The texts of the statements and schema steps of one layer. Names are checked
//! by `layer.rs` and quoted here; every value is a parameter. Every statement
//! that reads or writes rows holds `:tenant`, and leaves out deleted rows.

use crate::layer::Layer;

fn q(name: &str) -> String {
    format!("\"{name}\"")
}

/// The column of the alias `t`.
fn t(name: &str) -> String {
    format!("t.\"{name}\"")
}

/// The shape as WGS 84.
fn wgs(layer: &Layer, column: &str) -> String {
    if layer.srid == 4326 { column.to_owned() } else { format!("ST_Transform({column}, 4326)") }
}

/// The GeoJSON of parameter `$n`, in WGS 84.
fn given(n: usize) -> String {
    format!("ST_SetSRID(ST_GeomFromGeoJSON(${n}::text), 4326)")
}

/// A WGS 84 shape in the reference system of the column.
fn stored(layer: &Layer, shape: &str) -> String {
    if layer.srid == 4326 { shape.to_owned() } else { format!("ST_Transform({shape}, {})", layer.srid) }
}

/// Outer rings go counter-clockwise, as RFC 7946 asks.
fn geojson(layer: &Layer) -> String {
    format!("ST_AsGeoJSON(ST_ForcePolygonCCW({}), 9)", wgs(layer, &t(&layer.column)))
}

fn properties(layer: &Layer) -> String {
    let pairs: Vec<String> = layer.properties.iter().map(|name| format!("'{name}', {}", t(name))).collect();
    format!("jsonb_build_object({})::text", pairs.join(", "))
}

/// The rows of this tenant that are not deleted.
fn rows(layer: &Layer) -> String {
    let mut found = format!("{} = :tenant", t(&layer.tenant));
    if let Some(deleted) = &layer.deleted {
        found.push_str(&format!(" AND {} IS NULL", t(deleted)));
    }
    found
}

fn table(layer: &Layer) -> String {
    format!("{} AS t", q(&layer.table))
}

/// `$1` the shape or NULL, `$2` the key.
pub(crate) fn put(layer: &Layer) -> String {
    format!(
        "UPDATE {} SET {} = {} WHERE {} AND {} = $2::{}",
        table(layer),
        q(&layer.column),
        stored(layer, &given(1)),
        rows(layer),
        t(&layer.key),
        layer.key_type.cast()
    )
}

/// `$1` the key. One row: key, no distance, shape, properties.
pub(crate) fn get(layer: &Layer) -> String {
    format!(
        "SELECT {}::text, NULL::float8, {}, {} FROM {} WHERE {} AND {} = $1::{}",
        t(&layer.key),
        geojson(layer),
        properties(layer),
        table(layer),
        rows(layer),
        t(&layer.key),
        layer.key_type.cast()
    )
}

/// `$1` a point, `$2` the most rows, and with `within` `$3` metres. The closest
/// first. The inner order is the distance alone, so that the index serves it.
pub(crate) fn near(layer: &Layer, within: bool) -> String {
    let shape = format!("{}::geography", wgs(layer, &t(&layer.column)));
    let point = format!("{}::geography", given(1));
    let limit = if within { format!(" AND ST_DWithin({shape}, {point}, $3::float8)") } else { String::new() };
    format!(
        "SELECT n.id, n.metres, n.shape FROM (SELECT {}::text AS id, ST_Distance({shape}, {point}) AS metres, \
         {} AS shape, {} AS sort FROM {} WHERE {} AND {} IS NOT NULL{limit} \
         ORDER BY {shape} <-> {point} LIMIT $2::bigint) AS n ORDER BY n.metres, n.sort",
        t(&layer.key),
        geojson(layer),
        t(&layer.key),
        table(layer),
        rows(layer),
        t(&layer.column)
    )
}

/// The relations of `geo.match/1`, in the order of their statements.
pub(crate) const RELATIONS: [(&str, &str); 3] =
    [("inside", "ST_CoveredBy"), ("intersects", "ST_Intersects"), ("touches", "ST_Touches")];

/// `$1` a shape, `$2` the most rows.
pub(crate) fn matching(layer: &Layer, function: &str) -> String {
    format!(
        "SELECT {}::text, NULL::float8, {} FROM {} WHERE {} AND {function}({}, {}) ORDER BY {} LIMIT $2::bigint",
        t(&layer.key),
        geojson(layer),
        table(layer),
        rows(layer),
        wgs(layer, &t(&layer.column)),
        given(1),
        t(&layer.key)
    )
}

/// Which `bbox` a page asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bounds {
    All,
    One,
    /// West is larger than east: the box crosses the antimeridian.
    Across,
}

/// `$1` the key to start after or NULL, `$2` the most rows, then with a time
/// column the two ends of `datetime`, then the four numbers of `bbox`. A row
/// without a shape or a time matches them (OGC API Features, part 1).
pub(crate) fn items(layer: &Layer, bounds: Bounds) -> String {
    let key = t(&layer.key);
    let cast = layer.key_type.cast();
    let mut found = format!("{} AND ($1::{cast} IS NULL OR {key} > $1::{cast})", rows(layer));
    let mut next = 3;
    if let Some(time) = &layer.time {
        let time = t(time);
        found.push_str(&format!(
            " AND ($3::timestamptz IS NULL OR {time} IS NULL OR {time} >= $3::timestamptz) \
             AND ($4::timestamptz IS NULL OR {time} IS NULL OR {time} <= $4::timestamptz)"
        ));
        next = 5;
    }
    if bounds != Bounds::All {
        let [west, south, east, north] = [next, next + 1, next + 2, next + 3].map(|n| format!("${n}::float8"));
        let column = t(&layer.column);
        // Compared in WGS 84: a box of the whole world has no corners in many
        // other reference systems.
        let shape = wgs(layer, &column);
        let hit = |west: &str, east: &str| {
            format!("ST_Intersects({shape}, ST_MakeEnvelope({west}, {south}, {east}, {north}, 4326))")
        };
        let hits = match bounds {
            Bounds::Across => format!("{} OR {}", hit(&west, "180"), hit("-180", &east)),
            _ => hit(&west, &east),
        };
        found.push_str(&format!(" AND ({column} IS NULL OR {hits})"));
    }
    format!(
        "SELECT {key}::text, NULL::float8, {}, {} FROM {} WHERE {found} ORDER BY {key} LIMIT $2::bigint",
        geojson(layer),
        properties(layer),
        table(layer)
    )
}

/// `$1` the quoted table. The names and types of its columns, for the start checks.
pub(crate) const COLUMNS: &str = "SELECT attname::text, format_type(atttypid, atttypmod) FROM pg_attribute \
    WHERE attrelid = to_regclass($1::text) AND attnum > 0 AND NOT attisdropped AND :tenant::text IS NOT NULL";

pub(crate) const POSTGIS: &str =
    "SELECT extversion::text FROM pg_extension WHERE extname = 'postgis' AND :tenant::text IS NOT NULL";

pub(crate) const EXTENSION: &str = "CREATE EXTENSION IF NOT EXISTS postgis";

/// FNV-1a, so that a changed layer gets new names of steps and indexes.
fn mark(layer: &Layer) -> String {
    let said = format!("{}\t{}\t{}\t{}", layer.table, layer.column, layer.kind.name(), layer.srid);
    let hash = said.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3));
    format!("{hash:016x}")
}

/// The column, its index, and the index of the distances in metres, as
/// `(name of the step, text)`.
pub(crate) fn steps(layer: &Layer) -> [(String, String); 3] {
    let mark = mark(layer);
    let (table, column) = (q(&layer.table), q(&layer.column));
    // What the statements compare, so that the indexes serve them.
    let compared = wgs(layer, &column);
    [
        (
            format!("column_{mark}"),
            format!("ALTER TABLE {table} ADD COLUMN IF NOT EXISTS {column} geometry({}, {})", layer.kind.name(), layer.srid),
        ),
        (format!("index_{mark}"), format!("CREATE INDEX IF NOT EXISTS v2_geo_{mark} ON {table} USING gist ({compared})")),
        (
            format!("metres_{mark}"),
            format!(
                "CREATE INDEX IF NOT EXISTS v2_geo_{mark}_m ON {table} USING gist (({compared}::geography))"
            ),
        ),
    ]
}
