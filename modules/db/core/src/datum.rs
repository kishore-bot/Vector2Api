//! One value on its way to or from a database.

use std::sync::Arc;

/// A date, a UUID and a decimal travel as text. The driver knows the [`Kind`]
/// of the column and writes the type of its database.
///
/// [`Kind`]: crate::model::Kind
#[derive(Clone, Debug, PartialEq)]
pub enum Datum {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(Arc<str>),
    Bytes(Arc<[u8]>),
    /// Microseconds since 1970, UTC.
    Time(i64),
    /// A length of time in microseconds. Its own kind, so that it is never
    /// mixed up with a number.
    Duration(i64),
    /// For `in_`, and for the rows of one `add`.
    List(Arc<[Self]>),
}

impl Datum {
    #[must_use]
    pub const fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }
}
