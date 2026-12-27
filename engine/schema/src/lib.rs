//! Values, types of request data, and JSON in and out. Knows nothing about HTTP.

pub mod base64url;
mod call_json;
mod formats;
pub mod json;
mod json_schema;
mod read;
mod text_rule;
mod types;

pub use call_json::{Named, Slot, Split, split as split_input};
pub use json_schema::{input_schema, schema_of};
pub use formats::micros;
pub use read::{parse_foreign_json, parse_json, shorten};
pub use text_rule::TextRule;
pub use types::{
    Data, Fault, Field, MAX_PROBLEMS, MAX_TEXT_BYTES, Place, Problem, Type, data_kind,
};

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
