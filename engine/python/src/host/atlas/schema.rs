//! A type of the engine in the words of `v2-studio-format`. Defaults are left
//! out: a default may be a value that nobody should read.

use v2_schema::{Type, Value, schema_of};
use v2_studio_format::{Choice, Field, Schema};

fn count(value: usize) -> Option<u64> {
    u64::try_from(value).ok().filter(|value| *value < u64::from(u32::MAX))
}

/// The rule of a text in plain words, from its JSON Schema.
fn rule(ty: &Type) -> Option<String> {
    let schema: serde_json::Value = serde_json::from_str(&schema_of(ty)).ok()?;
    let format = schema.get("format").and_then(|value| value.as_str());
    let pattern = schema.get("pattern").and_then(|value| value.as_str());
    match (format, pattern) {
        (Some(format), _) => Some(format!("format {format}")),
        (None, Some(pattern)) => Some(format!("pattern {pattern}")),
        (None, None) => None,
    }
}

pub(super) fn schema(ty: &Type) -> Schema {
    match ty {
        Type::Bool => Schema::Bool,
        Type::Int { min, max } => Schema::Int {
            min: Some(*min).filter(|min| *min != i64::MIN),
            max: Some(*max).filter(|max| *max != i64::MAX),
        },
        Type::Float { min, max } => Schema::Float {
            min: Some(*min).filter(|min| min.is_finite()),
            max: Some(*max).filter(|max| max.is_finite()),
        },
        Type::Text { min_len, max_len, rule: ruled } => Schema::Text {
            min_len: count(*min_len).filter(|min| *min > 0),
            max_len: count(*max_len),
            rule: ruled.as_ref().and_then(|_| rule(ty)),
        },
        Type::Choice(values) => Schema::Choice {
            values: values.iter().filter_map(choice).collect(),
        },
        Type::Date => Schema::Date,
        Type::DateTime => Schema::DateTime,
        Type::Time => Schema::Time,
        Type::Duration { .. } => Schema::Duration,
        Type::Uuid => Schema::Uuid,
        Type::Decimal => Schema::Decimal,
        Type::Bytes { max_len } => Schema::Text {
            min_len: None,
            max_len: count(*max_len),
            rule: Some("bytes as base64url".into()),
        },
        Type::List { item, min_len, max_len, unique: _ } => Schema::List {
            item: Box::new(schema(item)),
            min_len: count(*min_len).filter(|min| *min > 0),
            max_len: count(*max_len),
        },
        Type::Object(fields) => Schema::Object {
            fields: fields
                .iter()
                .map(|field| Field {
                    name: field.name.to_string(),
                    schema: schema(&field.ty),
                    required: field.required,
                    default: None,
                })
                .collect(),
        },
        Type::Tuple(_) => Schema::Unknown,
        Type::Union(of) => Schema::Union { of: of.iter().map(schema).collect() },
        Type::Nullable(of) => Schema::Nullable { of: Box::new(schema(of)) },
    }
}

fn choice(value: &Value) -> Option<Choice> {
    match value {
        Value::Int(value) => Some(Choice::Int(*value)),
        Value::Text(value) => Some(Choice::Text(value.to_string())),
        _ => None,
    }
}
