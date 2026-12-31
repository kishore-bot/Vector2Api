//! The SQL functions of 1.0.0 `codec.py`, on every connection: the sort key of a
//! decimal, the words of a search, and exact sums, min and max of decimals.

use std::cmp::Ordering;
use std::time::UNIX_EPOCH;

use rusqlite::functions::{Aggregate, Context, FunctionFlags};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Error, Result, ffi};

use crate::decimal::{self, Exact};
use crate::time;

const FLAGS: FunctionFlags = FunctionFlags::SQLITE_UTF8.union(FunctionFlags::SQLITE_DETERMINISTIC);

/// Registers every function. A connection without them would sort decimals wrongly.
///
/// # Errors
/// SQLite refuses a function.
pub fn register(db: &Connection) -> Result<()> {
    // Marked deterministic: SQLite then reads the clock once for a statement and can
    // use an index for it. It is never used in an index or a check of a table.
    db.create_scalar_function("vector2_clock", 1, FLAGS, |ctx| clock(ctx))?;
    db.create_scalar_function("vector2_sort", 1, FLAGS, |ctx| sort(ctx))?;
    db.create_scalar_function("vector2_search", 2, FLAGS, |ctx| search(ctx))?;
    db.create_scalar_function("vector2_rank", 2, FLAGS, |ctx| rank(ctx))?;
    db.create_scalar_function("vector2_int", 1, FLAGS, |ctx| whole(ctx))?;
    db.create_scalar_function("vector2_float", 1, FLAGS, |ctx| finite(ctx))?;
    db.create_aggregate_function("vector2_sum", 1, FLAGS, Sum)?;
    db.create_aggregate_function("vector2_min", 1, FLAGS, Pick { largest: false })?;
    db.create_aggregate_function("vector2_max", 1, FLAGS, Pick { largest: true })?;
    db.create_aggregate_function("vector2_avg", 1, FLAGS, Avg)?;
    Ok(())
}

fn user(text: impl Into<String>) -> Error {
    Error::UserFunctionError(text.into().into())
}

/// The time of now plus the seconds, in the form that the columns store.
fn clock(ctx: &Context<'_>) -> Result<Option<String>> {
    let Some(seconds) = ctx.get::<Option<i64>>(0)? else {
        return Ok(None);
    };
    let since = v2_sdk::test::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| user("the clock of this computer is before 1970"))?;
    let micros = i64::try_from(since.as_micros()).map_err(|_| user("the clock is out of range"))?;
    let micros = micros.saturating_add(seconds.saturating_mul(1_000_000));
    time::text(micros).map(Some).map_err(|fault| user(format!("{fault:?}")))
}

/// A sum or product of whole numbers. SQLite gives a number with a point when it
/// passes 64 bits: that is refused, with a code that `fault` reads as a bad value.
fn whole(ctx: &Context<'_>) -> Result<Option<i64>> {
    match ctx.get_raw(0) {
        ValueRef::Null => Ok(None),
        ValueRef::Integer(value) => Ok(Some(value)),
        // No text: with one, SQLite would lose the code.
        _ => Err(Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_TOOBIG), None)),
    }
}

/// A sum or product with a float. SQLite keeps Infinity, which no answer can show.
fn finite(ctx: &Context<'_>) -> Result<Option<f64>> {
    let value = ctx.get::<Option<f64>>(0)?;
    match value {
        Some(number) if !number.is_finite() => Err(Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_TOOBIG), None)),
        other => Ok(other),
    }
}

fn sort(ctx: &Context<'_>) -> Result<Option<String>> {
    match ctx.get::<Option<String>>(0)? {
        None => Ok(None),
        Some(text) => {
            let canonical = decimal::canonical(&text).map_err(|fault| user(format!("{fault:?}")))?;
            decimal::sort_key(&canonical).map(Some).map_err(user)
        }
    }
}

/// The words of a text: letters and digits, without case. As `words_of` in 1.0.0.
fn words(text: &str) -> Vec<String> {
    v2_db::search::words(&text.to_lowercase()).map(str::to_owned).collect()
}

/// Every word of the second text is a word of the first. The second is what the
/// client sent, so it is cut into words here too. No word finds nothing.
fn search(ctx: &Context<'_>) -> Result<Option<bool>> {
    let (Some(text), Some(wanted)) = (ctx.get::<Option<String>>(0)?, ctx.get::<Option<String>>(1)?) else {
        return Ok(None);
    };
    let found = words(&text);
    let wanted = words(&wanted);
    Ok(Some(!wanted.is_empty() && wanted.iter().all(|word| found.contains(word))))
}

fn rank(ctx: &Context<'_>) -> Result<i64> {
    let (Some(text), Some(wanted)) = (ctx.get::<Option<String>>(0)?, ctx.get::<Option<String>>(1)?) else {
        return Ok(0);
    };
    let wanted = words(&wanted);
    let count = words(&text).iter().filter(|word| wanted.contains(word)).count();
    Ok(i64::try_from(count).unwrap_or(i64::MAX))
}

/// `vector2_sum`: exact, or NULL when no row has a value.
struct Sum;

impl Aggregate<Exact, Option<String>> for Sum {
    fn init(&self, _: &mut Context<'_>) -> Result<Exact> {
        Ok(Exact::default())
    }

    fn step(&self, ctx: &mut Context<'_>, acc: &mut Exact) -> Result<()> {
        if let Some(text) = ctx.get::<Option<String>>(0)? {
            acc.add(&text).map_err(|fault| user(format!("{fault:?}")))?;
        }
        Ok(())
    }

    fn finalize(&self, _: &mut Context<'_>, acc: Option<Exact>) -> Result<Option<String>> {
        Ok(acc.map(|sum| sum.text()))
    }
}

/// `vector2_avg`: the sum over the count of the values that are not NULL, with 34
/// digits. NULL when no row has a value.
struct Avg;

impl Aggregate<(Exact, u64), Option<String>> for Avg {
    fn init(&self, _: &mut Context<'_>) -> Result<(Exact, u64)> {
        Ok((Exact::default(), 0))
    }

    fn step(&self, ctx: &mut Context<'_>, acc: &mut (Exact, u64)) -> Result<()> {
        if let Some(text) = ctx.get::<Option<String>>(0)? {
            acc.0.add(&text).map_err(|fault| user(format!("{fault:?}")))?;
            acc.1 += 1;
        }
        Ok(())
    }

    fn finalize(&self, _: &mut Context<'_>, acc: Option<(Exact, u64)>) -> Result<Option<String>> {
        Ok(acc.and_then(|(sum, count)| (count > 0).then(|| decimal::average(&sum, count))))
    }
}

/// `vector2_min` and `vector2_max`: the exact decimal that is least or most.
struct Pick {
    largest: bool,
}

impl Aggregate<Option<String>, Option<String>> for Pick {
    fn init(&self, _: &mut Context<'_>) -> Result<Option<String>> {
        Ok(None)
    }

    fn step(&self, ctx: &mut Context<'_>, acc: &mut Option<String>) -> Result<()> {
        let Some(text) = ctx.get::<Option<String>>(0)? else {
            return Ok(());
        };
        let canonical = decimal::canonical(&text).map_err(|fault| user(format!("{fault:?}")))?;
        let better = match acc.as_deref() {
            None => true,
            Some(best) => {
                let order = decimal::compare(&canonical, best).map_err(|fault| user(format!("{fault:?}")))?;
                if self.largest { order == Ordering::Greater } else { order == Ordering::Less }
            }
        };
        if better {
            *acc = Some(canonical);
        }
        Ok(())
    }

    fn finalize(&self, _: &mut Context<'_>, acc: Option<Option<String>>) -> Result<Option<String>> {
        Ok(acc.flatten())
    }
}
