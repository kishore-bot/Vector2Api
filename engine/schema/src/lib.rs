//! Values, types of request data, and JSON in and out. Knows nothing about HTTP.

mod formats;
pub mod json;
mod read;
mod text_rule;
mod types;

pub use formats::micros;
pub use read::{parse_json, shorten};
pub use text_rule::TextRule;
pub use types::{Data, Field, MAX_PROBLEMS, MAX_TEXT_BYTES, Place, Problem, Type, data_kind};

/// A single value: a query argument, a table cell or a JSON value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    /// Always finite.
    Float(f64),
    Text(Box<str>),
}
