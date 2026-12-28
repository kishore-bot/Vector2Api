//! `set[T]`: a list whose values are all different, in their order. "The same"
//! is as Python's `set` compares them, so that no value is dropped silently.

use std::cmp::Ordering;

use crate::types::{Data, Type};
use crate::times::parse_duration;
use crate::{Value, micros};

/// What a value is compared by.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    Int(i64),
    Float(FloatKey),
    Text(Box<str>),
    Decimal(Decimal),
}

/// A finite number. `-0.0` is `0.0`.
#[derive(Debug, PartialEq)]
pub struct FloatKey(f64);

impl Eq for FloatKey {}

impl PartialOrd for FloatKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FloatKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// A decimal by its value: `1.5` is `1.50`, `-0` is `0`.
#[derive(Debug, PartialEq, Eq)]
pub struct Decimal {
    negative: bool,
    whole: Box<str>,
    part: Box<str>,
}

impl Decimal {
    fn new(text: &str) -> Self {
        let digits = text.strip_prefix('-').unwrap_or(text);
        let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
        let part = part.trim_end_matches('0');
        let zero = whole == "0" && part.is_empty();
        Self { negative: !zero && text.starts_with('-'), whole: whole.into(), part: part.into() }
    }
}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        // A checked decimal has no leading zero, so the longer whole is larger.
        let size = |one: &Self, two: &Self| {
            (one.whole.len(), &one.whole, &one.part).cmp(&(two.whole.len(), &two.whole, &two.part))
        };
        match (self.negative, other.negative) {
            (false, false) => size(self, other),
            (true, true) => size(other, self),
            (negative, _) => if negative { Ordering::Less } else { Ordering::Greater },
        }
    }
}

/// None for a value that already failed its check.
fn key(item: &Type, value: &Value) -> Option<Key> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(flag) => Key::Int(i64::from(*flag)),
        Value::Int(number) => Key::Int(*number),
        Value::Float(number) => Key::Float(FloatKey(if *number == 0.0 { 0.0 } else { *number })),
        Value::Text(text) => match item {
            Type::Uuid => Key::Text(text.to_ascii_lowercase().into()),
            Type::DateTime => Key::Int(micros(text)?),
            Type::Duration { .. } => Key::Int(parse_duration(text).ok()?),
            Type::Decimal => Key::Decimal(Decimal::new(text)),
            _ => Key::Text(text.clone()),
        },
    })
}

/// Puts the values of a set in their order, and says which positions, as they
/// came, hold a value that stands earlier. A list that has a value which already
/// failed stays as it is.
pub fn arrange(item: &Type, items: &mut Vec<Data>) -> Vec<usize> {
    let keys: Vec<Option<Key>> = items
        .iter()
        .map(|data| match data {
            Data::Value(value) => key(item, value),
            _ => None,
        })
        .collect();
    let mut order: Vec<usize> = (0..items.len()).filter(|at| keys[*at].is_some()).collect();
    // Stable: of two equal values the first comes first.
    order.sort_by(|a, b| keys[*a].cmp(&keys[*b]));
    let mut repeats: Vec<usize> =
        order.windows(2).filter(|pair| keys[pair[0]] == keys[pair[1]]).map(|pair| pair[1]).collect();
    repeats.sort_unstable();
    if repeats.is_empty() && order.len() == items.len() {
        let mut taken: Vec<Option<Data>> = std::mem::take(items).into_iter().map(Some).collect();
        items.extend(order.into_iter().filter_map(|at| taken[at].take()));
    }
    repeats
}

#[cfg(test)]
mod tests {
    use super::arrange;
    use crate::types::{Data, Type};
    use crate::Value;

    fn texts(all: &[&str]) -> Vec<Data> {
        all.iter().map(|one| Data::Value(Value::Text((*one).into()))).collect()
    }

    #[test]
    fn equal_values_are_found_however_they_are_written() {
        for (ty, pair) in [
            (Type::Decimal, ["1.5", "1.50"]),
            (Type::Decimal, ["0", "-0.0"]),
            (Type::DateTime, ["2026-01-01T10:00:00Z", "2026-01-01T11:00:00+01:00"]),
            (Type::Uuid, ["AB000000-0000-0000-0000-000000000000", "ab000000-0000-0000-0000-000000000000"]),
        ] {
            let mut items = texts(&["9999", pair[0], pair[1]]);
            if !matches!(ty, Type::Decimal) {
                items.remove(0);
                assert_eq!(arrange(&ty, &mut items), [1], "{pair:?}");
            } else {
                assert_eq!(arrange(&ty, &mut items), [2], "{pair:?}");
            }
        }
    }

    #[test]
    fn numbers_and_decimals_are_in_the_order_of_their_values() {
        let mut items = texts(&["10", "9.5", "-2", "-10", "9.05"]);
        assert!(arrange(&Type::Decimal, &mut items).is_empty());
        assert_eq!(items, texts(&["-10", "-2", "9.05", "9.5", "10"]));
        let mut numbers = vec![Data::Value(Value::Int(10)), Data::Value(Value::Int(-1)), Data::Value(Value::Int(2))];
        assert!(arrange(&Type::INT, &mut numbers).is_empty());
        assert_eq!(numbers[0], Data::Value(Value::Int(-1)));
    }
}
