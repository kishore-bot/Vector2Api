//! A row route from the manifest. It runs through `v2_db::row::operation`,
//! as in the Python-hosted server.

use std::time::Duration;

use serde_json::Value as Json;
use v2_db::row::{Kind, Parts, Reference, Row, Source, Statement};
use v2_db::{Explain, Fixed};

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
    let statement = |sql: &str, params: &[Json]| -> Result<Statement, String> {
        Ok(Statement {
            sql: sql.into(),
            params: params.iter().map(source).collect::<Result<_, _>>()?,
        })
    };
    let defaults = spec
        .defaults
        .iter()
        .map(|value| match fixed(value)? {
            Fixed::Value(param) => Ok(param),
            Fixed::Tenant => Err("a default is a value".to_owned()),
        })
        .collect::<Result<_, String>>()?;
    let refs = spec
        .refs
        .iter()
        .map(|(field, sql, missing)| Reference {
            field: *field,
            sql: sql.clone(),
            missing: missing.clone(),
        })
        .collect();
    let limit = Duration::try_from_secs_f64(spec.timeout)
        .map_err(|_| "the transaction timeout must be 0 or more")?;
    Row::new(Parts {
        kind: Kind::named(&spec.kind)?,
        statement: statement(&spec.statement, &spec.params)?,
        shown,
        missing: spec.missing.clone(),
        tenant: spec.tenant,
        defaults,
        version_at: spec.version_at,
        exists: match &spec.exists {
            Some(sql) => Some(statement(sql, &spec.exists_params)?),
            None => None,
        },
        refs,
        explain: Explain::new(spec.rules.clone(), spec.taken.clone())?,
        stale: spec.stale.clone(),
        in_use: spec.in_use.clone(),
        limit,
    })
}

/// A source as `_source` in `vector2/cli/native_build.py` writes it.
fn source(json: &Json) -> Result<Source, String> {
    let tag = json.get(0).and_then(Json::as_str);
    let at = || {
        json.get(1)
            .and_then(Json::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| format!("{json} has no place"))
    };
    match (tag, json.as_array().map(Vec::len)) {
        (Some("key"), Some(1)) => Ok(Source::Key),
        (Some("tenant"), Some(1)) => Ok(Source::Tenant),
        (Some("uuid"), Some(1)) => Ok(Source::Uuid),
        (Some("field"), Some(2)) => at().map(Source::Field),
        (Some("sent"), Some(2)) => at().map(Source::Sent),
        (Some("query"), Some(2)) => at().map(Source::Query),
        (Some("fixed"), Some(2)) => match fixed(&json[1])? {
            Fixed::Value(param) => Ok(Source::Fixed(param)),
            Fixed::Tenant => Ok(Source::Tenant),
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
        assert!(matches!(source(&json!(["uuid"])).unwrap(), Source::Uuid));
        assert!(matches!(
            source(&json!(["field", 2])).unwrap(),
            Source::Field(2)
        ));
        assert!(matches!(
            source(&json!(["sent", 0])).unwrap(),
            Source::Sent(0)
        ));
        assert!(matches!(
            source(&json!(["query", 0])).unwrap(),
            Source::Query(0)
        ));
        assert!(matches!(
            source(&json!(["fixed", ["int", 5]])).unwrap(),
            Source::Fixed(Param::One(v2_core::Value::Int(5)))
        ));
        for wrong in [
            json!(["key", 1]),
            json!(["fixed"]),
            json!(["field", -1]),
            json!(["field"]),
            json!(["body"]),
            json!(5),
        ] {
            assert!(source(&wrong).is_err(), "{wrong}");
        }
    }
}
