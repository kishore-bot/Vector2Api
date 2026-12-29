//! Bounded cases for local typed fixtures. This code performs no I/O.

use crate::distinct::distinct;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

const MAX_DEPTH: usize = 10;
const MAX_NODES: usize = 256;
const MAX_REPEAT: usize = 64;
const MAX_TEXT: usize = 4096;
const MAX_CASE_BYTES: usize = 32 * 1024;
const LIMIT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
pub(crate) enum Variant {
    Low,
    High,
    Under,
    Over,
    Blank,
    Nul,
    Long,
    Unicode,
    Wrong,
    Seeded,
}

const VARIANTS: [(Variant, &str); 10] = [
    (Variant::Low, "minimum"),
    (Variant::High, "maximum"),
    (Variant::Under, "below-minimum"),
    (Variant::Over, "above-maximum"),
    (Variant::Blank, "empty"),
    (Variant::Nul, "nul"),
    (Variant::Long, "long"),
    (Variant::Unicode, "unicode"),
    (Variant::Wrong, "wrong-type"),
    (Variant::Seeded, "seeded"),
];

struct Budget {
    rest: usize,
    until: Instant,
    seed: u64,
}

impl Budget {
    fn step(&mut self, depth: usize) -> Result<(), &'static str> {
        if self.rest == 0 || depth >= MAX_DEPTH || Instant::now() >= self.until {
            return Err("the fixture exceeds the generation budget");
        }
        self.rest -= 1;
        Ok(())
    }

    /// Fixed integer arithmetic gives the same sequence on each platform.
    fn next(&mut self) -> u64 {
        self.seed = self.seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        self.seed >> 32
    }
}

/// One numbered case. The case number and seed are enough to regenerate it.
#[derive(Debug, PartialEq, Eq)]
pub struct Case {
    pub number: usize,
    pub kind: &'static str,
    pub input: Vec<u8>,
}

/// Generate cases from a JSON Schema in the subset used for typed fixtures.
///
/// # Errors
/// The case number, fixture type or one of its sizes is outside the supported limits.
pub fn cases(schema: &Value, seed: u64, only: Option<usize>) -> Result<Vec<Case>, &'static str> {
    if only.is_some_and(|number| number >= VARIANTS.len()) {
        return Err("the case number must be from 0 to 9");
    }
    let until = Instant::now() + LIMIT;
    let mut out = Vec::new();
    for (number, &(variant, kind)) in VARIANTS.iter().enumerate() {
        if only.is_some_and(|selected| selected != number) {
            continue;
        }
        let mut budget = Budget { rest: MAX_NODES, until, seed };
        let value = sample(schema, variant, 0, &mut budget)?;
        let input = serde_json::to_vec(&value).map_err(|_| "the case cannot be written as JSON")?;
        if input.len() > MAX_CASE_BYTES {
            return Err("the generated case is larger than 32 KiB");
        }
        out.push(Case { number, kind, input });
    }
    Ok(out)
}

fn sample(schema: &Value, variant: Variant, depth: usize, budget: &mut Budget) -> Result<Value, &'static str> {
    budget.step(depth)?;
    if let Some(choices) = schema["anyOf"].as_array() {
        if choices.is_empty() || choices.len() > MAX_REPEAT {
            return Err("the union must have from 1 to 64 options");
        }
        let at = if matches!(variant, Variant::High) { choices.len() - 1 } else { 0 };
        return sample(&choices[at], variant, depth + 1, budget);
    }
    if let Some(choices) = schema["enum"].as_array() {
        if choices.is_empty() || choices.len() > MAX_REPEAT
            || choices.iter().any(|one| !(one.is_null() || one.is_boolean() || one.is_number() || one.as_str().is_some_and(|text| text.len() <= MAX_TEXT)))
        {
            return Err("the enum needs up to 64 bounded scalar options");
        }
        if matches!(variant, Variant::Wrong) {
            return Ok(json!([]));
        }
        let at = if matches!(variant, Variant::High) { choices.len() - 1 } else { 0 };
        return Ok(choices[at].clone());
    }
    if schema.get("$ref").is_some() {
        return Err("inline referenced types in the fixture");
    }
    match schema["type"].as_str() {
        Some("object") => object(schema, variant, depth, budget),
        Some("array") => array(schema, variant, depth, budget),
        Some("string") => string(schema, variant, MAX_TEXT),
        Some("integer") => Ok(integer(schema, variant, budget.next())),
        Some("number") => Ok(number(schema, variant, budget.next())),
        Some("boolean") => Ok(if matches!(variant, Variant::Wrong) { json!("true") } else { json!(matches!(variant, Variant::High)) }),
        Some("null") => Ok(if matches!(variant, Variant::Wrong) { json!(false) } else { Value::Null }),
        _ => Err("the fixture contains an unsupported type"),
    }
}

fn object(schema: &Value, variant: Variant, depth: usize, budget: &mut Budget) -> Result<Value, &'static str> {
    let fields = schema["properties"].as_object().ok_or("an object fixture needs properties")?;
    if fields.len() > MAX_REPEAT || fields.keys().any(|name| name.len() > 64) {
        return Err("an object fixture allows up to 64 short field names");
    }
    if matches!(variant, Variant::Wrong) && depth > 0 {
        return Ok(Value::Array(Vec::new()));
    }
    if matches!(variant, Variant::Blank) {
        return Ok(Value::Object(Map::new()));
    }
    let mut made = Map::new();
    for (name, field) in fields {
        made.insert(name.clone(), sample(field, variant, depth + 1, budget)?);
    }
    Ok(Value::Object(made))
}

fn array(schema: &Value, variant: Variant, depth: usize, budget: &mut Budget) -> Result<Value, &'static str> {
    if matches!(variant, Variant::Wrong) {
        return Ok(Value::Object(Map::new()));
    }
    let prefix = schema["prefixItems"].as_array();
    let default_min = prefix.map_or(0, Vec::len);
    let min = length(schema, "minItems", default_min, MAX_REPEAT)?;
    let max = length(schema, "maxItems", prefix.map_or(3.max(min), Vec::len), MAX_REPEAT)?;
    if min > max {
        return Err("the fixture has reversed item limits");
    }
    let count = match variant {
        Variant::High => max,
        Variant::Under => min.saturating_sub(1),
        Variant::Over => max + 1,
        Variant::Blank => 0,
        _ => min.max(usize::from(max != 0)),
    };
    let mut made = Vec::new();
    for index in 0..count {
        let item = prefix.and_then(|prefix| prefix.get(index)).unwrap_or(&schema["items"]);
        made.push(if item.is_null() || item == &Value::Bool(false) {
            budget.step(depth + 1)?;
            Value::Null
        } else {
            sample(item, variant, depth + 1, budget)?
        });
    }
    Ok(Value::Array(distinct(schema, made)))
}

pub(crate) fn length(schema: &Value, key: &str, default: usize, limit: usize) -> Result<usize, &'static str> {
    match schema.get(key) {
        None if default <= limit => Ok(default),
        None => Err("the fixture exceeds a length limit"),
        Some(value) => value.as_u64().and_then(|count| usize::try_from(count).ok())
            .filter(|count| *count <= limit).ok_or("the fixture exceeds a length limit"),
    }
}

pub(crate) fn string(schema: &Value, variant: Variant, limit: usize) -> Result<Value, &'static str> {
    let min = length(schema, "minLength", 0, limit)?;
    let max = length(schema, "maxLength", min.max(16), limit)?;
    if min > max {
        return Err("the fixture has reversed text limits");
    }
    let text = match variant {
        Variant::Wrong => return Ok(json!(false)),
        Variant::Low => "a".repeat(min),
        Variant::High => "a".repeat(max),
        Variant::Under => "a".repeat(min.saturating_sub(1)),
        Variant::Over => "a".repeat(max + 1),
        Variant::Blank => String::new(),
        Variant::Nul => "\0".to_owned(),
        Variant::Unicode => "\u{00e9}\u{0301}\u{1f600}\u{4e2d}".to_owned(),
        Variant::Long => "a".repeat(MAX_TEXT),
        Variant::Seeded => match schema["format"].as_str() {
            Some("date") => "2030-01-01".to_owned(),
            Some("date-time") => "2030-01-01T00:00:00Z".to_owned(),
            Some("time-local") => "00:00:00".to_owned(),
            Some("iso8601-duration") => "PT1S".to_owned(),
            Some("uuid") => "00000000-0000-4000-8000-000000000000".to_owned(),
            _ => "0".repeat(min.max(usize::from(max != 0))),
        },
    };
    Ok(Value::String(text))
}

pub(crate) fn integer(schema: &Value, variant: Variant, seed: u64) -> Value {
    let min = schema["minimum"].as_i64().unwrap_or(i64::MIN);
    let max = schema["maximum"].as_i64().unwrap_or(i64::MAX);
    match variant {
        Variant::Wrong => json!("fixture"),
        Variant::Low => json!(min),
        Variant::High => json!(max),
        Variant::Under => min.checked_sub(1).map_or(Value::Null, |n| json!(n)),
        Variant::Over => max.checked_add(1).map_or(Value::Null, |n| json!(n)),
        _ => json!(i64::from((seed % 21) as u8) - 10),
    }
}

pub(crate) fn number(schema: &Value, variant: Variant, seed: u64) -> Value {
    let min = schema["minimum"].as_f64().unwrap_or(-10.0);
    let max = schema["maximum"].as_f64().unwrap_or(10.0);
    match variant {
        Variant::Wrong => json!("fixture"),
        Variant::Low => json!(min),
        Variant::High => json!(max),
        Variant::Under => json!(min.next_down()),
        Variant::Over => json!(max.next_up()),
        _ => json!(f64::from((seed % 21) as u8) - 10.0),
    }
}
