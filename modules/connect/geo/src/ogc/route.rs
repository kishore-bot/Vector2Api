//! What a path and a query ask, and whether the caller may have it. All of this
//! is settled before the database is asked.

use super::query::{self, Params};
use crate::asker::Asker;
use crate::layer::Layer;
use crate::settings::Config;
use crate::sql::Bounds;

#[derive(Debug, PartialEq)]
pub(crate) enum Want {
    Landing,
    Conformance,
    Api,
    Collections,
    Collection(usize),
    Items(usize, Page),
    Item(usize, String),
}

#[derive(Debug, PartialEq)]
pub(crate) struct Page {
    pub(crate) after: Option<String>,
    pub(crate) limit: i64,
    pub(crate) ends: [Option<String>; 2],
    pub(crate) bounds: Bounds,
    pub(crate) sides: Vec<f64>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Asked {
    pub(crate) want: Want,
    pub(crate) params: Params,
}

/// The status, the code and the text of a refusal.
pub(crate) type Refusal = (i64, &'static str, String);

fn bad(message: String) -> Refusal {
    (400, "InvalidParameterValue", message)
}

fn missing() -> Refusal {
    (404, "NotFound", "there is nothing here".into())
}

/// The layer of a published collection that the caller may read.
fn layer<'a>(config: &'a Config, asker: &Asker, name: &str) -> Result<(usize, &'a Layer), Refusal> {
    let (at, layer) = config.layer(name).filter(|(_, layer)| layer.publish).ok_or_else(missing)?;
    if !asker.may(layer.allow.as_deref()) {
        return Err((403, "Forbidden", "you may not read this collection".into()));
    }
    Ok((at, layer))
}

/// `rest` is the path below `[geo] ogc`.
pub(crate) fn read(config: &Config, asker: &Asker, rest: &str, raw: &str) -> Result<Asked, Refusal> {
    let parts: Vec<&str> = rest.trim_matches('/').splitn(4, '/').filter(|part| !part.is_empty()).collect();
    let params = |known: &[&str]| Params::read(raw, known).map_err(bad);
    let plain = |want: Want| Ok(Asked { want, params: params(&[])? });
    match parts[..] {
        [] => plain(Want::Landing),
        ["conformance"] => plain(Want::Conformance),
        ["api"] => plain(Want::Api),
        ["collections"] => plain(Want::Collections),
        ["collections", name] => plain(Want::Collection(layer(config, asker, name)?.0)),
        ["collections", name, "items"] => {
            let (at, found) = layer(config, asker, name)?;
            let params = params(&["bbox", "datetime", "limit", "after"])?;
            let after = params.get("after").map(str::to_owned);
            if after.as_deref().is_some_and(|key| !found.key_type.fits(key)) {
                return Err(bad("after must be the key of a next link".into()));
            }
            let (bounds, sides) = query::bbox(params.get("bbox"), config.box_degrees).map_err(bad)?;
            let page = Page {
                after,
                limit: query::limit(params.get("limit"), config.page, config.most).map_err(bad)?,
                ends: query::datetime(params.get("datetime")).map_err(bad)?,
                bounds,
                sides,
            };
            Ok(Asked { want: Want::Items(at, page), params })
        }
        ["collections", name, "items", key] => {
            let (at, found) = layer(config, asker, name)?;
            let params = params(&[])?;
            if !found.key_type.fits(key) {
                return Err(missing());
            }
            Ok(Asked { want: Want::Item(at, key.to_owned()), params })
        }
        _ => Err(missing()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::tests::parks;

    fn config() -> Config {
        let mut hidden = parks();
        hidden.name = "hidden".into();
        hidden.publish = false;
        let mut staff = parks();
        staff.name = "staff".into();
        staff.allow = Some("staff:read".into());
        Config { layers: vec![parks(), hidden, staff], most: 100, ..Config::default() }
    }

    fn caller(permissions: &[&str]) -> Asker {
        Asker::of("acme", permissions)
    }

    fn status(permissions: &[&str], rest: &str, query: &str) -> Option<i64> {
        read(&config(), &caller(permissions), rest, query).err().map(|refusal| refusal.0)
    }

    #[test]
    fn a_collection_needs_to_be_published_and_allowed() {
        assert_eq!(status(&[], "collections/parks/items", ""), None);
        assert_eq!(status(&[], "collections/hidden/items", ""), Some(404));
        assert_eq!(status(&[], "collections/nothing", ""), Some(404));
        for rest in ["collections/staff", "collections/staff/items", "collections/staff/items/1"] {
            assert_eq!(status(&[], rest, ""), Some(403), "{rest}");
            assert_eq!(status(&["parks:read"], rest, ""), Some(403), "{rest}");
            assert_eq!(status(&["staff:read"], rest, ""), None, "{rest}");
        }
    }

    #[test]
    fn what_is_not_a_value_never_reaches_the_database() {
        for query in ["limit=1%3BDROP", "bbox=1,2,3,4%27", "after=1%20OR%201=1", "datetime=x", "filter=1=1", "f=html"] {
            assert_eq!(status(&[], "collections/parks/items", query), Some(400), "{query}");
        }
        assert_eq!(status(&[], "collections/parks/items/1%20OR%201=1", ""), Some(404));
        // The rest of the path is the key, so this is not one.
        assert_eq!(status(&[], "collections/parks/items/1/x", ""), Some(404));
    }

    #[test]
    fn a_limit_over_the_most_is_lowered() {
        let asked = read(&config(), &caller(&[]), "/collections/parks/items", "limit=100000").unwrap();
        assert!(matches!(asked.want, Want::Items(0, Page { limit: 100, .. })), "{asked:?}");
    }
}
