//! The shape of one value, as `engine/schema` checks it.

use serde::{Deserialize, Serialize};

/// Where a value of a request goes. `body`: at most one, and its value IS the
/// body.
///
/// ```json
/// "query"
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum In {
    Path,
    Query,
    Header,
    Cookie,
    Body,
    #[serde(other)]
    Unknown,
}

/// ```json
/// {"name": "page", "place": "query", "schema": {"kind": "int", "min": 1}, "required": false}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    pub place: In,
    pub schema: Schema,
    #[serde(default)]
    pub required: bool,
}

/// ```json
/// {"name": "qty", "schema": {"kind": "int"}, "required": false, "default": "1"}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub schema: Schema,
    #[serde(default)]
    pub required: bool,
    /// As JSON text.
    #[serde(default)]
    pub default: Option<String>,
}

/// One allowed value: a number or a text.
///
/// ```json
/// "open"
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Choice {
    Int(i64),
    Text(String),
}

/// ```json
/// {"kind": "list", "item": {"kind": "nullable", "of": {"kind": "uuid"}}, "max_len": 100}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schema {
    Bool,
    Int {
        #[serde(default)]
        min: Option<i64>,
        #[serde(default)]
        max: Option<i64>,
    },
    Float {
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
    },
    Text {
        #[serde(default)]
        min_len: Option<u64>,
        #[serde(default)]
        max_len: Option<u64>,
        /// In plain words, such as `an e-mail address`.
        #[serde(default)]
        rule: Option<String>,
    },
    Choice {
        values: Vec<Choice>,
    },
    Date,
    DateTime,
    /// A time of day without a zone.
    Time,
    Duration,
    Uuid,
    /// A number written as text, so no digit is lost.
    Decimal,
    List {
        item: Box<Schema>,
        #[serde(default)]
        min_len: Option<u64>,
        #[serde(default)]
        max_len: Option<u64>,
    },
    Object {
        fields: Vec<Field>,
    },
    Union {
        of: Vec<Schema>,
    },
    Nullable {
        of: Box<Schema>,
    },
    /// A kind from a newer `vector2`: written as JSON by hand.
    #[serde(other)]
    Unknown,
}
