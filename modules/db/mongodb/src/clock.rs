//! The clock of the database. `$$NOW` is one moment for a whole command, in
//! milliseconds, as MongoDB keeps every time.

use mongodb::bson::{Bson, doc};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::op::Slot;

use crate::fill;

/// The clock, plus the whole seconds in the slot. It works in the pipeline of an
/// update and under `$expr`.
pub(crate) fn expression(values: &[Datum], plus: Option<Slot>) -> Result<Bson, Fault> {
    let Some(at) = plus else { return Ok(Bson::String("$$NOW".into())) };
    let wrong = || Fault::Form("the seconds added to the database clock are a whole number".into());
    let Datum::Int(seconds) = fill::slot(values, at)? else { return Err(wrong()) };
    let millis = seconds.checked_mul(1000).ok_or_else(wrong)?;
    Ok(Bson::Document(doc! { "$add": ["$$NOW", millis] }))
}
