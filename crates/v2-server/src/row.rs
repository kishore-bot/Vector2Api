//! A row route from the manifest. It runs through `v2_db::row::operation`,
//! as in the Python-hosted server.

use serde_json::Value as Json;
use v2_db::row::{Kind, Parts, Row, Source};

use crate::manifest::RowSpec;
use crate::shape::{fixed, shape};

/// The engine's row route from the manifest.
///
/// # Errors
/// A part that does not fit, for the startup message.
pub fn build(spec: &RowSpec) -> Result<Row, String> {
    let shown = spec
        .shown
        .iter()
        .map(|field| Ok((field.name.as_str(), shape(&field.shape)?)))
        .collect::<Result<_, String>>()?;
    let params = spec.params.iter().map(source).collect::<Result<_, _>>()?;
    Row::new(Parts {
        kind: Kind::named(&spec.kind)?,
        statement: spec.statement.clone(),
        params,
        shown,
        missing: spec.missing.clone(),
        tenant: spec.tenant,
    })
}

/// `["key"]`, `["tenant"]` or `["fixed", value]`, as `_source` in
/// `vector2/cli/native_build.py` writes them.
fn source(json: &Json) -> Result<Source, String> {
    let tag = json.get(0).and_then(Json::as_str);
    match (tag, json.as_array().map(Vec::len)) {
        (Some("key"), Some(1)) => Ok(Source::Key),
        (Some("tenant"), Some(1)) => Ok(Source::Tenant),
        (Some("fixed"), Some(2)) => match fixed(&json[1])? {
            v2_db::Fixed::Value(param) => Ok(Source::Fixed(param)),
            v2_db::Fixed::Tenant => Ok(Source::Tenant),
        },
        _ => Err(format!("{json} is not a source of a row value")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use v2_db::Param;

    use super::*;

    #[test]
    fn reads_the_sources() {
        assert!(matches!(source(&json!(["key"])).unwrap(), Source::Key));
        assert!(matches!(
            source(&json!(["tenant"])).unwrap(),
            Source::Tenant
        ));
        assert!(matches!(
            source(&json!(["fixed", ["int", 5]])).unwrap(),
            Source::Fixed(Param::One(v2_core::Value::Int(5)))
        ));
        for wrong in [
            json!(["key", 1]),
            json!(["fixed"]),
            json!(["body"]),
            json!(5),
        ] {
            assert!(source(&wrong).is_err(), "{wrong}");
        }
    }
}
