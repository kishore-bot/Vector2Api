//! The cells of an answer for the Python side: an owned value of the SDK.

use v2_sdk::Val;

use crate::datum::Datum;
use crate::driver::Fault;

/// A value as a cell. A time is `["time", INT]`, the same tagged form that the
/// arguments use, so a time and a whole number never look alike.
///
/// # Errors
/// A NaN or an infinity cannot be sent as a cell.
pub fn val(value: &Datum) -> Result<Val, Fault> {
    Ok(match value {
        Datum::Null => Val::Null,
        Datum::Bool(flag) => Val::Bool(*flag),
        Datum::Int(number) => Val::Int(*number),
        Datum::Float(number) if number.is_finite() => Val::Float(*number),
        Datum::Float(_) => return Err(Fault::Broken("NaN or infinity cannot be sent as a cell".into())),
        Datum::Text(text) => Val::Text(text.to_string()),
        Datum::Bytes(bytes) => Val::Bytes(bytes.to_vec()),
        Datum::Time(micros) => Val::List(vec![Val::Text("time".into()), Val::Int(*micros)]),
        Datum::Duration(micros) => Val::List(vec![Val::Text("span".into()), Val::Int(*micros)]),
        Datum::List(items) => Val::List(items.iter().map(val).collect::<Result<_, _>>()?),
    })
}
