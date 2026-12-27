//! `geo.load/1` and `geo.ready/1`, which the engine calls at the start. The
//! module runs on PostgreSQL with PostGIS only, and every layer is compared
//! with its table before the port is open.

use v2_sdk::{Call, Error, Reply, Work};

use crate::core::{Core, Shared};
use crate::layer::{KeyType, Layer};
use crate::statements::{COLUMNS, POSTGIS};

const NEEDS: &str = "geo needs PostgreSQL with PostGIS: set [geo] database to a postgres entry of [db], \
    install PostGIS on that server and run `vector2 migrate`";

/// The tenant of the statements that read the schema only.
const START: &str = "geo:start";

fn not_ready(message: String) -> Error {
    Error::failed("not_ready", message)
}

async fn loaded(core: &Core) -> Result<(), Error> {
    core.fixed.load().await.map_err(|error| not_ready(format!("{}. {NEEDS}", error.message())))
}

/// `prepare`: the statements and schema steps reach the database module.
pub(crate) fn load(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        loaded(&core).await?;
        Ok(Reply::Nothing)
    })
}

/// Compares a layer with the `(name, type)` of the columns of its table.
pub(crate) fn check(layer: &Layer, columns: &[(String, String)]) -> Result<(), String> {
    let place = format!("[geo.{}] the table {}", layer.name, layer.table);
    if columns.is_empty() {
        return Err(format!("{place} is not there; add its model and run `vector2 migrate`"));
    }
    let of = |name: &str| columns.iter().find(|(column, _)| column == name).map(|(_, kind)| kind.as_str());
    let need = |name: &str| of(name).ok_or_else(|| format!("{place} has no column {name}"));
    let shape = format!("geometry({},{})", layer.kind.name(), layer.srid);
    let found = of(&layer.column).ok_or_else(|| format!("{place} has no column {}; run `vector2 migrate`", layer.column))?;
    if found != shape {
        return Err(format!(
            "{place}: the column {} is {found}, not {shape}. Name another column, or drop it and run `vector2 migrate`",
            layer.column
        ));
    }
    let key = need(&layer.key)?;
    let fits = match layer.key_type {
        KeyType::Int => matches!(key, "bigint" | "integer" | "smallint"),
        KeyType::Uuid => key == "uuid",
        KeyType::Text => key == "text" || key.starts_with("character"),
    };
    if !fits {
        return Err(format!("{place}: the column {} is {key}; set key_type to fit it", layer.key));
    }
    let tenant = need(&layer.tenant)?;
    if !(tenant == "text" || tenant == "uuid" || tenant.starts_with("character")) {
        return Err(format!("{place}: the tenant column {} is {tenant}; it must hold text", layer.tenant));
    }
    match &layer.deleted {
        Some(deleted) => drop(need(deleted)?),
        None if of("deleted_at").is_some() => {
            return Err(format!("{place} has deleted_at: set deleted = \"deleted_at\", or deleted rows would show"));
        }
        None => {}
    }
    if let Some(time) = &layer.time {
        let found = need(time)?;
        if !(found.starts_with("timestamp") || found == "date") {
            return Err(format!("{place}: the time column {time} is {found}; it must be a date or a timestamp"));
        }
    }
    layer.properties.iter().try_for_each(|name| need(name).map(drop))
}

async fn checked(core: &Core) -> Result<(), Error> {
    loaded(core).await?;
    let postgis = core.run(POSTGIS, None, START, &[]).await.map_err(|_| not_ready(NEEDS.into()))?;
    if postgis.rows().is_empty() {
        return Err(not_ready(NEEDS.into()));
    }
    for layer in &core.config.layers {
        let table = format!("\"{}\"", layer.table);
        let found = core.run(COLUMNS, None, START, &[table.into()]).await?;
        let columns = found
            .rows()
            .iter()
            .map(|row| Ok((row.get::<String>(0)?, row.get::<String>(1)?)))
            .collect::<Result<Vec<_>, Error>>()?;
        check(layer, &columns).map_err(not_ready)?;
    }
    Ok(())
}

/// `ready`: before the port is open.
pub(crate) fn ready(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        checked(&core).await?;
        Ok(Reply::Nothing)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::tests::parks;

    fn table(changed: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut columns: Vec<(String, String)> =
            [("id", "bigint"), ("tenant_id", "text"), ("name", "text"), ("shape", "geometry(Point,4326)")]
                .map(|(name, kind)| (name.to_owned(), kind.to_owned()))
                .into();
        for (name, kind) in changed {
            columns.retain(|(column, _)| column != name);
            if !kind.is_empty() {
                columns.push(((*name).to_owned(), (*kind).to_owned()));
            }
        }
        columns
    }

    #[test]
    fn a_table_that_does_not_fit_stops_the_start() {
        assert_eq!(check(&parks(), &table(&[])), Ok(()));
        assert!(check(&parks(), &[]).is_err());
        for wrong in [
            ("tenant_id", ""),
            ("tenant_id", "bigint"),
            ("shape", "geometry(Polygon,4326)"),
            ("shape", "text"),
            ("id", "uuid"),
            ("name", ""),
            // Deleted rows would show.
            ("deleted_at", "timestamp with time zone"),
        ] {
            assert!(check(&parks(), &table(&[wrong])).is_err(), "{wrong:?}");
        }
    }
}
