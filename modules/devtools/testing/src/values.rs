//! The values of one place: one that fits the declared type, and the strange
//! ones. The strange scalars are those of the fixture maker in `fuzz.rs`.

use crate::distinct::distinct;
use serde_json::{Value, json};

use crate::fuzz::{self, Variant, length};
use crate::maker::{Step, build};

/// Characters of the longest text that the engine accepts, and one over it.
const MAX_CHARS: usize = 262_145;
/// Items of the longest list that is sent, one over the default limit of a list.
const MAX_ITEMS: usize = 1001;

/// What replaces the value of one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edge {
    Omit,
    Null,
    Wrong,
    Blank,
    Nul,
    Under,
    Over,
    Low,
    High,
    Unicode,
    Long,
}

pub(crate) const EDGES: [Edge; 11] = [
    Edge::Omit, Edge::Wrong, Edge::Null, Edge::Blank, Edge::Nul, Edge::Under,
    Edge::Over, Edge::Low, Edge::High, Edge::Unicode, Edge::Long,
];

impl Edge {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Omit => "left out",
            Self::Null => "null",
            Self::Wrong => "a wrong type",
            Self::Blank => "empty",
            Self::Nul => "a NUL",
            Self::Under => "below the minimum",
            Self::Over => "above the maximum",
            Self::Low => "the minimum",
            Self::High => "the maximum",
            Self::Unicode => "unusual Unicode",
            Self::Long => "long",
        }
    }
}

/// splitmix64: the same numbers on every computer.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    pub(crate) fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit.max(1)
    }
}

/// Whether the edge says something about a place of this schema.
pub(crate) fn applies(schema: &Value, edge: Edge, path: &[Step]) -> bool {
    let kind = schema["type"].as_str();
    let text = kind == Some("string") && schema.get("enum").is_none();
    let bytes = schema.get("contentEncoding").is_some();
    let number = matches!(kind, Some("integer" | "number"));
    let list = kind == Some("array");
    let limit = |name: &str| schema.get(name).is_some();
    match edge {
        Edge::Omit => matches!(path.last(), Some(Step::Key(_))),
        Edge::Null | Edge::Wrong => true,
        Edge::Blank => text || list || kind == Some("object"),
        Edge::Nul | Edge::Unicode | Edge::Long => text && !bytes,
        Edge::Under => {
            (text && schema["minLength"].as_u64().is_some_and(|min| min > 0))
                || (number && limit("minimum"))
                || (list && schema["minItems"].as_u64().is_some_and(|min| min > 0))
        }
        Edge::Over => (text && sendable(schema)) || (number && limit("maximum")) || (list && limit("maxItems")),
        Edge::Low => text || number || list,
        Edge::High => (text && sendable(schema)) || number || (list && limit("maxItems")),
    }
}

/// The text has a limit, and one that is short enough to send. That of large
/// `bytes` is not.
fn sendable(schema: &Value) -> bool {
    schema["maxLength"].as_u64().is_some_and(|max| max < MAX_CHARS as u64)
}

/// The schema of a text with a limit that can be sent, so a larger one never
/// takes a route out of the run.
fn clamped(schema: &Value) -> Value {
    let mut schema = schema.clone();
    if schema.get("maxLength").is_some() && !sendable(&schema) {
        schema["maxLength"] = json!(MAX_CHARS - 1);
    }
    schema
}

/// The strange value of a place. None: it cannot be made.
pub(crate) fn edge(schema: &Value, edge: Edge, rng: &mut Rng) -> Option<Value> {
    let kind = schema["type"].as_str();
    let variant = match edge {
        Edge::Null | Edge::Omit => return Some(Value::Null),
        Edge::Wrong => return Some(wrong(schema)),
        Edge::Blank => Variant::Blank,
        Edge::Nul => Variant::Nul,
        Edge::Under => Variant::Under,
        Edge::Over => Variant::Over,
        Edge::Low => Variant::Low,
        Edge::High => Variant::High,
        Edge::Unicode => Variant::Unicode,
        Edge::Long => Variant::Long,
    };
    match kind {
        Some("string") => fuzz::string(&clamped(schema), variant, MAX_CHARS).ok(),
        Some("integer") => Some(fuzz::integer(schema, variant, rng.next())),
        Some("number") => Some(fuzz::number(schema, variant, rng.next())),
        Some("object") => Some(json!({})),
        // A tuple has exactly its places, so it has no longer or shorter form
        // but the empty one.
        Some("array") if schema.get("prefixItems").is_some() => match variant {
            Variant::Blank | Variant::Under => Some(json!([])),
            _ => {
                let mut whole = build(schema, None, true, 0, rng)?;
                if matches!(variant, Variant::Over) {
                    whole.as_array_mut()?.push(Value::Null);
                }
                Some(whole)
            }
        },
        Some("array") => {
            let limit = |name: &str, default: usize| length(schema, name, default, MAX_ITEMS - 1).ok();
            let count = match variant {
                Variant::Blank => 0,
                Variant::Low => limit("minItems", 0)?,
                Variant::Under => limit("minItems", 0)?.saturating_sub(1),
                Variant::High => limit("maxItems", 3)?,
                _ => limit("maxItems", 3)? + 1,
            };
            // A whole item, so the handler sees a full list and not a refusal.
            let item = build(&schema["items"], None, true, 0, rng)?;
            Some(Value::Array(distinct(schema, vec![item; count.min(MAX_ITEMS)])))
        }
        _ => None,
    }
}

fn wrong(schema: &Value) -> Value {
    match schema["type"].as_str() {
        Some("string") => json!(false),
        Some("boolean") => json!("true"),
        Some("array") => json!({}),
        Some("object") => json!([]),
        _ if schema.get("enum").is_some() => json!([]),
        _ => json!("fuzz"),
    }
}

/// Items of a list in a value that fits: one, or as many as the type needs.
pub(crate) fn item_count(schema: &Value, target: Option<&Step>) -> Option<usize> {
    let count = |name: &str| schema[name].as_u64().and_then(|count| usize::try_from(count).ok());
    let needed = count("minItems").unwrap_or(0);
    let room = count("maxItems").unwrap_or(MAX_ITEMS);
    let target = match target {
        Some(Step::Item(at)) => at + 1,
        _ => 0,
    };
    let wanted = needed.max(1).min(room).max(target);
    (wanted <= MAX_ITEMS).then_some(wanted)
}

/// A value that fits, for a place that is not the strange one. A pattern of the
/// app's own may still refuse it; the report then says the route was not reached.
pub(crate) fn valid(schema: &Value, rng: &mut Rng) -> Option<Value> {
    if let Some(choices) = schema["enum"].as_array() {
        return choices.get(rng.below(choices.len() as u64) as usize).cloned();
    }
    Some(match schema["type"].as_str() {
        Some("string") => Value::String(text(schema, rng)?),
        Some("integer") => json!(integer(schema, rng)),
        Some("number") => {
            let min = schema["minimum"].as_f64();
            let max = schema["maximum"].as_f64();
            let low = min.unwrap_or_else(|| max.map_or(1.0, |max| max.min(1.0)));
            let high = max.map_or(low + 20.0, |max| max.min(low + 20.0));
            json!(low + (high - low) * (rng.below(5) as f64 / 4.0))
        }
        Some("boolean") => json!(rng.below(2) == 0),
        Some("null") => Value::Null,
        Some("object") => json!({}),
        _ => return None,
    })
}

/// Small numbers from 1, which are the likely keys of a new database.
fn integer(schema: &Value, rng: &mut Rng) -> i64 {
    let max = schema["maximum"].as_i64();
    let min = schema["minimum"].as_i64();
    let low = min.map_or_else(|| max.map_or(1, |max| max.min(1)), |min| if min <= 1 && max.is_none_or(|max| max >= 1) { 1 } else { min });
    let high = max.map_or_else(|| low.saturating_add(4), |max| max.min(low.saturating_add(4)));
    low.saturating_add(rng.below(high.abs_diff(low).saturating_add(1)) as i64)
}

fn text(schema: &Value, rng: &mut Rng) -> Option<String> {
    let known = match schema["format"].as_str() {
        Some("email") => Some("fuzz@example.test"),
        Some("uri") => Some("https://example.test/x"),
        Some("date") => Some("2030-01-02"),
        Some("date-time") => Some("2030-01-02T03:04:05Z"),
        Some("time-local") => Some("03:04:05"),
        Some("iso8601-duration") => Some("PT1M"),
        Some("uuid") => Some("00000000-0000-4000-8000-000000000001"),
        _ => None,
    };
    if let Some(known) = known {
        return Some(known.to_owned());
    }
    let schema = &clamped(schema);
    let min = length(schema, "minLength", 0, MAX_CHARS).ok()?;
    let max = length(schema, "maxLength", min.max(16), MAX_CHARS).ok()?;
    // Digits fit a decimal number and base64url, and many patterns of a code.
    let digits = schema.get("pattern").is_some() || schema.get("contentEncoding").is_some();
    let base = if schema.get("contentEncoding").is_some() { 4 } else { 1 };
    let count = min.max(base).saturating_add(rng.below(6) as usize).min(max);
    let count = count - count % base;
    let letters: &[u8] = if digits { b"0123456789" } else { b"abcdefghijklmnopqrstuvwxyz" };
    let first = digits.then_some('1');
    let rest = (first.map_or(0, |_| 1)..count).map(|_| char::from(letters[rng.below(letters.len() as u64) as usize]));
    Some(first.into_iter().take(count).chain(rest).collect())
}
