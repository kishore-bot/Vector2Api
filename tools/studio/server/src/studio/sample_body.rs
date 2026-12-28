//! A value that fits a schema, to start a body from. Optional fields are left
//! out.

use serde_json::{Map, Value, json};
use v2_studio_format::{Choice, Schema};

pub fn sample(schema: &Schema) -> Value {
    match schema {
        Schema::Bool => json!(false),
        Schema::Int { min, max } => json!(0.clamp(
            min.unwrap_or(i64::MIN),
            max.unwrap_or(i64::MAX).max(min.unwrap_or(i64::MIN))
        )),
        Schema::Float { min, .. } => json!(min.unwrap_or(0.0)),
        Schema::Text { .. } => json!("text"),
        Schema::Choice { values } => match values.first() {
            Some(Choice::Int(number)) => json!(number),
            Some(Choice::Text(text)) => json!(text),
            None => Value::Null,
        },
        Schema::Date => json!("2026-01-01"),
        Schema::DateTime => json!("2026-01-01T00:00:00Z"),
        Schema::Time => json!("12:00:00"),
        Schema::Duration => json!("PT1H"),
        Schema::Uuid => json!("00000000-0000-0000-0000-000000000000"),
        Schema::Decimal => json!("0.00"),
        Schema::List { item, .. } => json!([sample(item)]),
        Schema::Object { fields } => {
            let required = fields.iter().filter(|field| field.required);
            Value::Object(
                required
                    .map(|field| (field.name.clone(), sample(&field.schema)))
                    .collect::<Map<_, _>>(),
            )
        }
        Schema::Union { of } => of.first().map_or(Value::Null, sample),
        Schema::Nullable { .. } | Schema::Unknown => Value::Null,
    }
}
