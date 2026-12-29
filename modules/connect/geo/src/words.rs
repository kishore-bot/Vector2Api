//! The words of the app: `geo.put/1`, `geo.get/1`, `geo.near/1` and
//! `geo.match/1`. The first argument is the caller cell of the engine; the last
//! one is the transaction of a `@command`, or NULL. Every statement holds the
//! tenant of the caller.

use v2_db_use::{FixedAnswer, FixedRow, Param};
use v2_sdk::{Call, Error, Reply, Val, Work};

use crate::asker::{Asker, asker};
use crate::core::Shared;
use crate::layer::{KeyType, Layer};
use crate::settings::MOST_METRES;
use crate::shape::{self, Kind};
use crate::sql::RELATIONS;
use crate::statements::Funs;

fn invalid(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn text(cells: &[Val], at: usize) -> Result<&str, Error> {
    match cells.get(at) {
        Some(Val::Text(text)) => Ok(text),
        _ => Err(invalid(format!("argument {at} must be a text"))),
    }
}

fn layer<'a>(core: &'a Shared, cells: &[Val]) -> Result<(&'a Layer, Funs), Error> {
    let name = text(cells, 1)?;
    let (at, layer) = core.config.layer(name).ok_or_else(|| invalid(format!("there is no layer [geo.{name}]")))?;
    Ok((layer, core.funs[at]))
}

fn key(layer: &Layer, cells: &[Val]) -> Result<Param, Error> {
    let text = match &cells[2] {
        Val::Int(number) => number.to_string(),
        Val::Text(text) => text.clone(),
        _ => return Err(invalid("the key must be a number or a text")),
    };
    if !layer.key_type.fits(&text) {
        return Err(invalid(format!("this is not a key of [geo.{}]", layer.name)));
    }
    Ok(text_key(layer, text))
}

/// The database module takes a number for a number column.
pub(crate) fn text_key(layer: &Layer, text: String) -> Param {
    match text.parse::<i64>() {
        Ok(number) if layer.key_type == KeyType::Int => number.into(),
        _ => text.into(),
    }
}

/// The checked GeoJSON of the cells `at` (type) and `at + 1` (coordinates).
fn given(core: &Shared, cells: &[Val], at: usize) -> Result<(Kind, String), Error> {
    shape::text(text(cells, at)?, &cells[at + 1], core.config.points).map_err(invalid)
}

/// The most rows: what the call asks, lowered to `[geo] most`.
fn limit(core: &Shared, cells: &[Val], at: usize) -> Result<i64, Error> {
    match cells[at] {
        Val::Int(limit) if limit >= 1 => Ok(limit.min(core.config.most)),
        _ => Err(invalid("limit must be a whole number, at least 1")),
    }
}

fn transaction(cells: &[Val], at: usize) -> Result<Option<i64>, Error> {
    match cells[at] {
        Val::Null => Ok(None),
        Val::Int(number) => Ok(Some(number)),
        _ => Err(invalid("the transaction must be a number")),
    }
}

/// `metres` of `near`, when it is given.
fn metres(value: &Val) -> Result<Option<f64>, Error> {
    let metres = match value {
        Val::Null => return Ok(None),
        Val::Float(metres) => *metres,
        Val::Int(metres) => *metres as f64,
        _ => return Err(invalid("metres must be a number")),
    };
    if metres > 0.0 && metres <= MOST_METRES {
        Ok(Some(metres))
    } else {
        Err(invalid(format!("metres must be above 0 and at most {MOST_METRES}")))
    }
}

fn stored(row: &FixedRow) -> Result<Val, Error> {
    match row.get::<Option<String>>(2)? {
        Some(text) => shape::cells(&text).map_err(|why| Error::failed("geo", why)),
        None => Ok(Val::Null),
    }
}

/// `[[key, metres or NULL, shape or NULL], ...]`.
fn found(answer: &FixedAnswer) -> Result<Val, Error> {
    let rows = answer
        .rows()
        .iter()
        .map(|row| {
            let distance = row.get::<Option<f64>>(1)?.map_or(Val::Null, Val::Float);
            Ok(Val::list([Val::Text(row.get(0)?), distance, stored(row)?]))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(Val::list(rows))
}

/// Reads the arguments now, and runs the future that `run` makes of them.
fn serve<T: 'static>(
    call: Call<Shared>,
    count: usize,
    read: impl FnOnce(&Shared, &[Val]) -> Result<T, Error>,
    run: impl AsyncFnOnce(Shared, Asker, T) -> Result<Val, Error> + 'static,
) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| {
        let asker = asker(&args, 0)?;
        match args.to_val() {
            Val::List(cells) if cells.len() == count => Ok((asker, read(&core, &cells)?)),
            _ => Err(invalid(format!("the call takes {count} arguments"))),
        }
    });
    Box::pin(async move {
        let (asker, given) = asked?;
        run(core, asker, given).await.map(Reply::Value)
    })
}

/// `[asker, layer, key, type or NULL, coordinates or NULL, tx]` -> whether the
/// row was there.
pub(crate) fn put(call: Call<Shared>) -> Work {
    serve(
        call,
        6,
        |core, cells| {
            let (layer, funs) = layer(core, cells)?;
            let shape = match matches!(cells[3], Val::Null) {
                true => Param::NONE,
                false => {
                    let (kind, text) = given(core, cells, 3)?;
                    if kind != layer.kind {
                        return Err(invalid(format!("[geo.{}] holds a {}", layer.name, layer.kind.name())));
                    }
                    text.into()
                }
            };
            Ok((funs.put, [shape, key(layer, cells)?], transaction(cells, 5)?))
        },
        async |core, asker, (fun, values, tx)| {
            let done = core.run(fun, tx, &asker.tenant, &values).await?;
            Ok(Val::Bool(done.changed() > 0))
        },
    )
}

/// `[asker, layer, key, tx]` -> the shape, or NULL.
pub(crate) fn get(call: Call<Shared>) -> Work {
    serve(
        call,
        4,
        |core, cells| {
            let (layer, funs) = layer(core, cells)?;
            Ok((funs.get, [key(layer, cells)?], transaction(cells, 3)?))
        },
        async |core, asker, (fun, values, tx)| {
            let done = core.run(fun, tx, &asker.tenant, &values).await?;
            done.rows().first().map_or(Ok(Val::Null), stored)
        },
    )
}

/// `[asker, layer, "Point", coordinates, metres or NULL, limit, tx]`, the
/// closest first.
pub(crate) fn near(call: Call<Shared>) -> Work {
    serve(
        call,
        7,
        |core, cells| {
            let (_, funs) = layer(core, cells)?;
            let (kind, point) = given(core, cells, 2)?;
            if kind != Kind::Point {
                return Err(invalid("near takes a Point"));
            }
            let mut values: Vec<Param> = vec![point.into(), limit(core, cells, 5)?.into()];
            let fun = match metres(&cells[4])? {
                Some(metres) => {
                    values.push(metres.into());
                    funs.within
                }
                None => funs.nearest,
            };
            Ok((fun, values, transaction(cells, 6)?))
        },
        async |core, asker, (fun, values, tx)| found(&core.run(fun, tx, &asker.tenant, &values).await?),
    )
}

/// `[asker, layer, "inside"|"intersects"|"touches", type, coordinates, limit, tx]`.
pub(crate) fn matching(call: Call<Shared>) -> Work {
    serve(
        call,
        7,
        |core, cells| {
            let (_, funs) = layer(core, cells)?;
            let word = text(cells, 2)?;
            let at = RELATIONS.iter().position(|(name, _)| *name == word).ok_or_else(|| invalid("unknown relation"))?;
            let (kind, shape) = given(core, cells, 3)?;
            if word == "inside" && kind != Kind::Polygon {
                return Err(invalid("inside takes a Polygon"));
            }
            let values: [Param; 2] = [shape.into(), limit(core, cells, 5)?.into()];
            Ok((funs.matching[at], values, transaction(cells, 6)?))
        },
        async |core, asker, (fun, values, tx)| found(&core.run(fun, tx, &asker.tenant, &values).await?),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metres_are_a_positive_number_or_nothing() {
        assert_eq!(metres(&Val::Null).unwrap(), None);
        assert_eq!(metres(&Val::Int(5)).unwrap(), Some(5.0));
        for wrong in [Val::Int(0), Val::Float(-1.0), Val::Float(f64::NAN), Val::Float(1e12), Val::from("1); --")] {
            assert!(metres(&wrong).is_err(), "{wrong:?}");
        }
    }
}
