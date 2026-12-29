//! The clock of the database, in the form that a time is stored in: fixed-width
//! UTC text with six digits of microseconds (`value::time`). `toString` of a
//! time leaves out zero parts, so the text is built from the parts.

use v2_db::op::Slot;

use crate::cypher::stmt::Ctx;
use crate::value::encode::Enc;

/// An expression that gives the time of the statement, plus the whole seconds in
/// the slot.
pub fn now(cx: &mut Ctx<'_>, plus: Option<Slot>) -> String {
    let moment = match plus {
        Some(slot) => {
            let seconds = cx.slot(slot, Enc::Value(v2_db::model::Kind::Int));
            format!("datetime.statement('UTC') + duration({{seconds: {seconds}}})")
        }
        None => "datetime.statement('UTC')".to_owned(),
    };
    let two = |part: &str| format!("right('0' + toString(t.{part}), 2)");
    format!(
        "[t IN [{moment}] | toString(t.year) + '-' + {} + '-' + {} + 'T' + {} + ':' + {} + ':' + {} \
         + '.' + right('000000' + toString(t.microsecond), 6) + '+00:00'][0]",
        two("month"),
        two("day"),
        two("hour"),
        two("minute"),
        two("second"),
    )
}
