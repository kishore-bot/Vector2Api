//! Rows of the database as GeoJSON features.

use serde_json::{Map, Value, json};
use v2_db_use::FixedRow;
use v2_sdk::Error;

use super::pages::{GEOJSON, JSON, link};
use crate::layer::{KeyType, Layer};

/// A row is `key, no distance, shape, properties`.
pub(crate) fn feature(layer: &Layer, row: &FixedRow) -> Result<Value, Error> {
    made(layer, &row.get::<String>(0)?, row.get::<Option<String>>(2)?.as_deref(), &row.get::<String>(3)?)
        .ok_or_else(|| Error::failed("geo", "the database gave a row that is not JSON"))
}

fn made(layer: &Layer, key: &str, shape: Option<&str>, properties: &str) -> Option<Value> {
    let id = match layer.key_type {
        KeyType::Int => Value::from(key.parse::<i64>().ok()?),
        _ => Value::from(key),
    };
    let geometry = match shape {
        Some(text) => serde_json::from_str(text).ok()?,
        None => Value::Null,
    };
    let properties: Map<String, Value> = serde_json::from_str(properties).ok()?;
    Some(json!({ "type": "Feature", "id": id, "geometry": geometry, "properties": properties }))
}

/// A page of at most `limit` features. `rows` may hold one more, which only says
/// that there is a next page: nothing of it is in the answer.
pub(crate) fn page(
    mut features: Vec<Value>,
    limit: usize,
    own: String,
    next: impl FnOnce(&str) -> String,
) -> Value {
    let more = features.len() > limit;
    features.truncate(limit);
    let mut links = vec![link(own, "self", GEOJSON)];
    if let Some(last) = features.last().filter(|_| more) {
        let after = match &last["id"] {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        links.push(link(next(&after), "next", GEOJSON));
    }
    json!({
        "type": "FeatureCollection",
        "numberReturned": features.len(),
        "features": features,
        "links": links,
    })
}

/// One feature with its links.
pub(crate) fn single(mut feature: Value, own: String, collection: String) -> Value {
    feature["links"] = json!([link(own, "self", GEOJSON), link(collection, "collection", JSON)]);
    feature
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::tests::parks;

    #[test]
    fn the_row_over_the_limit_only_makes_the_next_link() {
        let features: Vec<Value> =
            (1..=3).map(|id| made(&parks(), &id.to_string(), None, r#"{"name":"a"}"#).unwrap()).collect();
        let found = page(features.clone(), 2, "/s".into(), |after| format!("/n?after={after}"));
        assert_eq!((found["numberReturned"].as_u64(), found["features"].as_array().unwrap().len()), (Some(2), 2));
        assert_eq!(found["links"][1]["href"], "/n?after=2");
        assert!(found.get("numberMatched").is_none());
        let last = page(features, 3, "/s".into(), |_| String::new());
        assert_eq!(last["links"].as_array().unwrap().len(), 1);
    }
}
