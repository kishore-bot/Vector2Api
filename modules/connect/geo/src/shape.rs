//! GeoJSON geometries (RFC 7946): Point, LineString and Polygon in WGS 84,
//! longitude before latitude. A shape is checked here before it reaches the
//! database, and a shape of the database is checked before it reaches the app.

use serde_json::{Value, json};
use v2_sdk::Val;

/// The most rings of one polygon.
const MOST_RINGS: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Point,
    Line,
    Polygon,
}

impl Kind {
    /// The name in GeoJSON and in PostGIS.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Point => "Point",
            Self::Line => "LineString",
            Self::Polygon => "Polygon",
        }
    }

    pub(crate) fn of(name: &str) -> Option<Self> {
        [Self::Point, Self::Line, Self::Polygon].into_iter().find(|kind| kind.name() == name)
    }
}

fn number(value: &Val) -> Result<f64, String> {
    let number = match value {
        // Exact enough: a coordinate is far below 2^53.
        Val::Int(number) => *number as f64,
        Val::Float(number) => *number,
        _ => return Err("a coordinate must be a number".into()),
    };
    if number.is_finite() { Ok(number) } else { Err("a coordinate must be a finite number".into()) }
}

fn items<'a>(value: &'a Val, what: &str) -> Result<&'a [Val], String> {
    match value {
        Val::List(items) => Ok(items),
        _ => Err(format!("{what} must be a list")),
    }
}

/// `[longitude, latitude]`. An altitude is refused: the columns hold two numbers.
fn position(value: &Val) -> Result<[f64; 2], String> {
    let [x, y] = items(value, "a position")? else {
        return Err("a position is [longitude, latitude], without an altitude".into());
    };
    let (x, y) = (number(x)?, number(y)?);
    if !(-180.0..=180.0).contains(&x) || !(-90.0..=90.0).contains(&y) {
        return Err("write longitude (-180 to 180) first, then latitude (-90 to 90)".into());
    }
    Ok([x, y])
}

/// Positions, counted against what is left of the limit before they are read.
fn positions(value: &Val, left: &mut usize) -> Result<Vec<[f64; 2]>, String> {
    let list = items(value, "coordinates")?;
    *left = left.checked_sub(list.len()).ok_or("the shape has too many points; [geo] points says how many it may have")?;
    list.iter().map(position).collect()
}

/// The GeoJSON text of a shape that passed every check.
pub(crate) fn text(kind: &str, coordinates: &Val, most_points: usize) -> Result<(Kind, String), String> {
    let kind = Kind::of(kind).ok_or("the type must be Point, LineString or Polygon")?;
    let mut left = most_points;
    let coordinates = match kind {
        Kind::Point => json!(position(coordinates)?),
        Kind::Line => {
            let line = positions(coordinates, &mut left)?;
            if line.len() < 2 {
                return Err("a LineString needs at least 2 points".into());
            }
            json!(line)
        }
        Kind::Polygon => {
            let rings = items(coordinates, "coordinates")?;
            if rings.is_empty() || rings.len() > MOST_RINGS {
                return Err(format!("a Polygon needs 1 to {MOST_RINGS} rings"));
            }
            let mut read = Vec::with_capacity(rings.len());
            for ring in rings {
                let ring = positions(ring, &mut left)?;
                if ring.len() < 4 || ring.first() != ring.last() {
                    return Err("a ring of a Polygon needs at least 4 points, and its last one is its first".into());
                }
                read.push(ring);
            }
            json!(read)
        }
    };
    Ok((kind, json!({ "type": kind.name(), "coordinates": coordinates }).to_string()))
}

fn cell(value: &Value) -> Option<Val> {
    match value {
        Value::Number(number) => number.as_f64().map(Val::Float),
        Value::Array(items) => items.iter().map(cell).collect::<Option<_>>().map(Val::List),
        _ => None,
    }
}

/// `[type, coordinates]` of the GeoJSON of the database.
pub(crate) fn cells(geojson: &str) -> Result<Val, String> {
    let odd = || "the database holds a shape that is not a Point, LineString or Polygon".to_owned();
    let value: Value = serde_json::from_str(geojson).map_err(|_| odd())?;
    let kind = value["type"].as_str().and_then(Kind::of).ok_or_else(odd)?;
    let coordinates = cell(&value["coordinates"]).ok_or_else(odd)?;
    Ok(Val::list([Val::from(kind.name()), coordinates]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: f64, y: f64) -> Val {
        Val::list([Val::Float(x), Val::Float(y)])
    }

    fn ring(points: &[(f64, f64)]) -> Val {
        Val::list(points.iter().map(|(x, y)| point(*x, *y)))
    }

    #[test]
    fn good_shapes_become_geojson() {
        let (kind, made) = text("Point", &point(10.0, 20.0), 10).unwrap();
        assert_eq!((kind, made.as_str()), (Kind::Point, r#"{"coordinates":[10.0,20.0],"type":"Point"}"#));
        let square = Val::list([ring(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0)])]);
        assert!(text("Polygon", &square, 4).is_ok());
    }

    #[test]
    fn broken_shapes_are_refused() {
        let open = Val::list([ring(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)])]);
        let short = Val::list([ring(&[(0.0, 0.0), (1.0, 0.0), (0.0, 0.0)])]);
        let three = Val::list([Val::Int(1), Val::Int(2), Val::Int(3)]);
        let words = Val::list([Val::from("1); DROP TABLE parks"), Val::Int(2)]);
        for (kind, coordinates) in [
            ("Polygon", open),
            ("Polygon", short),
            ("Polygon", Val::list([])),
            ("Point", three),
            ("Point", words),
            ("Point", point(200.0, 0.0)),
            ("Point", point(0.0, 91.0)),
            ("Point", point(f64::NAN, 0.0)),
            ("Point", point(0.0, f64::INFINITY)),
            ("LineString", ring(&[(0.0, 0.0)])),
            ("MultiPoint", ring(&[(0.0, 0.0)])),
        ] {
            assert!(text(kind, &coordinates, 100).is_err(), "{kind} {coordinates:?}");
        }
        assert!(text("LineString", &ring(&[(0.0, 0.0), (1.0, 1.0), (2.0, 2.0)]), 2).is_err());
    }

    #[test]
    fn only_three_kinds_leave_the_database() {
        assert!(cells(r#"{"type":"Point","coordinates":[1,2]}"#).is_ok());
        for wrong in [r#"{"type":"MultiPoint","coordinates":[[1,2]]}"#, r#"{"type":"Point","coordinates":["a"]}"#, "x"] {
            assert!(cells(wrong).is_err(), "{wrong}");
        }
    }
}
