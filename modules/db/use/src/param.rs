//! The values that go into a call, and how a cell of an answer is read.

use v2_db::datum::Datum;
use v2_sdk::Val;

/// A moment in UTC, as microseconds since 1970.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(pub i64);

impl Time {
    /// The clock of this machine. A lease uses [`crate::clock`] instead.
    #[must_use]
    pub fn now() -> Self {
        let since = v2_sdk::test::now().duration_since(std::time::UNIX_EPOCH);
        Self(since.map_or(0, |past| i64::try_from(past.as_micros()).unwrap_or(i64::MAX)))
    }
}

/// One value for an argument. Every plain Rust value turns into one.
#[derive(Clone, Debug, PartialEq)]
pub struct Param(pub(crate) Datum);

impl Param {
    /// The empty value.
    pub const NONE: Self = Self(Datum::Null);
}

impl From<bool> for Param {
    fn from(value: bool) -> Self {
        Self(Datum::Bool(value))
    }
}

impl From<i64> for Param {
    fn from(value: i64) -> Self {
        Self(Datum::Int(value))
    }
}

impl From<f64> for Param {
    fn from(value: f64) -> Self {
        Self(Datum::Float(value))
    }
}

impl From<&str> for Param {
    fn from(value: &str) -> Self {
        Self(Datum::Text(value.into()))
    }
}

impl From<&[u8]> for Param {
    fn from(value: &[u8]) -> Self {
        Self(Datum::Bytes(value.into()))
    }
}

impl From<String> for Param {
    fn from(value: String) -> Self {
        Self(Datum::Text(value.into()))
    }
}

impl From<Time> for Param {
    fn from(value: Time) -> Self {
        Self(Datum::Time(value.0))
    }
}

impl<T: Into<Param>> From<Option<T>> for Param {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::NONE, Into::into)
    }
}

impl<T: Into<Param>> From<Vec<T>> for Param {
    fn from(values: Vec<T>) -> Self {
        Self(Datum::List(values.into_iter().map(|value| value.into().0).collect::<Vec<_>>().into()))
    }
}

/// What a cell of a row can be read as.
pub trait FromCell: Sized {
    /// `None` when the cell holds something else.
    fn from_cell(cell: &Val) -> Option<Self>;
}

impl FromCell for bool {
    fn from_cell(cell: &Val) -> Option<Self> {
        match cell {
            Val::Bool(value) => Some(*value),
            _ => None,
        }
    }
}

impl FromCell for i64 {
    fn from_cell(cell: &Val) -> Option<Self> {
        match cell {
            Val::Int(value) => Some(*value),
            _ => None,
        }
    }
}

impl FromCell for f64 {
    fn from_cell(cell: &Val) -> Option<Self> {
        match cell {
            Val::Float(value) => Some(*value),
            _ => None,
        }
    }
}

/// Also a UUID, a date and a decimal.
impl FromCell for String {
    fn from_cell(cell: &Val) -> Option<Self> {
        match cell {
            Val::Text(value) => Some(value.clone()),
            _ => None,
        }
    }
}

/// A column of bytes.
impl FromCell for Vec<u8> {
    fn from_cell(cell: &Val) -> Option<Self> {
        match cell {
            Val::Bytes(value) => Some(value.to_vec()),
            _ => None,
        }
    }
}

impl FromCell for Time {
    fn from_cell(cell: &Val) -> Option<Self> {
        match cell {
            Val::List(items) => match items.as_slice() {
                [Val::Text(tag), Val::Int(micros)] if tag == "time" => Some(Self(*micros)),
                _ => None,
            },
            _ => None,
        }
    }
}

impl<T: FromCell> FromCell for Option<T> {
    fn from_cell(cell: &Val) -> Option<Self> {
        match cell {
            Val::Null => Some(None),
            other => T::from_cell(other).map(Some),
        }
    }
}
