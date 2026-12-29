//! The documents about the service: landing page, conformance, collections and
//! the description of the API.

use serde_json::{Value, json};

use crate::layer::Layer;
use crate::settings::Config;

pub(crate) const JSON: &str = "application/json";
pub(crate) const GEOJSON: &str = "application/geo+json";
pub(crate) const OPENAPI: &str = "application/vnd.oai.openapi+json;version=3.0";
const CRS84: &str = "http://www.opengis.net/def/crs/OGC/1.3/CRS84";
/// Only the classes that are there.
const CLASSES: [&str; 2] = [
    "http://www.opengis.net/spec/ogcapi-features-1/1.0/conf/core",
    "http://www.opengis.net/spec/ogcapi-features-1/1.0/conf/geojson",
];

pub(crate) fn link(href: String, rel: &str, kind: &str) -> Value {
    json!({ "href": href, "rel": rel, "type": kind })
}

pub(crate) fn landing(config: &Config, base: &str) -> Value {
    json!({
        "title": config.title,
        "links": [
            link(base.to_owned(), "self", JSON),
            link(format!("{base}/api"), "service-desc", OPENAPI),
            link(format!("{base}/conformance"), "conformance", JSON),
            link(format!("{base}/collections"), "data", JSON),
        ],
    })
}

pub(crate) fn conformance() -> Value {
    json!({ "conformsTo": CLASSES })
}

pub(crate) fn collection(layer: &Layer, base: &str) -> Value {
    let own = format!("{base}/collections/{}", layer.name);
    json!({
        "id": layer.name,
        "title": layer.title,
        "itemType": "feature",
        "crs": [CRS84],
        "links": [link(own.clone(), "self", JSON), link(format!("{own}/items"), "items", GEOJSON)],
    })
}

/// `layers`: those that the caller may read.
pub(crate) fn collections<'a>(layers: impl Iterator<Item = &'a Layer>, base: &str) -> Value {
    json!({
        "links": [link(format!("{base}/collections"), "self", JSON)],
        "collections": layers.map(|layer| collection(layer, base)).collect::<Vec<_>>(),
    })
}

fn parameter(name: &str, place: &str, schema: Value) -> Value {
    json!({ "name": name, "in": place, "required": place == "path", "style": if place == "path" { "simple" } else { "form" }, "explode": false, "schema": schema })
}

fn get(summary: &str, media: &str, parameters: Vec<Value>) -> Value {
    json!({ "get": {
        "summary": summary,
        "parameters": parameters,
        "responses": { "200": { "description": summary, "content": { media: { "schema": { "type": "object" } } } } },
    } })
}

/// OpenAPI 3.0 of what the caller may read.
pub(crate) fn api<'a>(config: &Config, layers: impl Iterator<Item = &'a Layer>, base: &str) -> Value {
    let text = || json!({ "type": "string" });
    let mut paths = serde_json::Map::new();
    paths.insert("/".into(), get("Landing page", JSON, vec![]));
    paths.insert("/conformance".into(), get("Conformance classes", JSON, vec![]));
    paths.insert("/collections".into(), get("Collections", JSON, vec![]));
    for layer in layers {
        let own = format!("/collections/{}", layer.name);
        paths.insert(own.clone(), get("Collection", JSON, vec![]));
        let bbox = json!({ "type": "array", "oneOf": [{ "minItems": 4, "maxItems": 4 }, { "minItems": 6, "maxItems": 6 }], "items": { "type": "number" } });
        let limit = json!({ "type": "integer", "minimum": 1, "maximum": config.most, "default": config.page });
        let parameters = vec![
            parameter("bbox", "query", bbox),
            parameter("datetime", "query", text()),
            parameter("limit", "query", limit),
            parameter("after", "query", text()),
        ];
        paths.insert(format!("{own}/items"), get("Features", GEOJSON, parameters));
        let parameters = vec![parameter("featureId", "path", text())];
        paths.insert(format!("{own}/items/{{featureId}}"), get("One feature", GEOJSON, parameters));
    }
    json!({
        "openapi": "3.0.3",
        "info": { "title": config.title, "version": "1.0" },
        "servers": [{ "url": base }],
        "paths": paths,
    })
}
