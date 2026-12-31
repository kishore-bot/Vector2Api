//! `set[T]`: a list whose values are all different, in their order. "The same"
//! is as Python's `set` compares them, so that no value is dropped silently.

use std::cmp::Ordering;

use crate::types::{Data, Fault, Type};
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

/// Python hashes a number by this prime.
const PRIME: u128 = (1 << 61) - 1;

/// The inverse of 10 for that prime: for the digits after the point.
const TENTH: u128 = 2_075_258_708_292_324_556;

/// So many different values of one hash do not come by chance.
const MOST_ALIKE: usize = 16;

/// What Python's `hash` makes of a UUID or a decimal. Anybody can write many of one
/// hash, and a `set` compares each new one with all of them (python/cpython#164719).
/// Texts and times have a hash that nobody outside knows; an `int` of 64 bits and
/// a `float` have too few values of one hash to matter.
fn hash(item: &Type, value: &Value) -> Option<(bool, u128)> {
    let Value::Text(text) = value else { return None };
    let digits = |text: &str, radix: u32| {
        text.chars()
            .filter_map(|one| one.to_digit(radix))
            .fold(0, |sum, one| (sum * u128::from(radix) + u128::from(one)) % PRIME)
    };
    match item {
        Type::Uuid => Some((false, digits(text, 16))),
        Type::Decimal => {
            let part = text.split_once('.').map_or(0, |(_, part)| part.len());
            let sum = (0..part).fold(digits(text, 10), |sum, _| sum * TENTH % PRIME);
            Some((text.starts_with('-'), sum))
        }
        _ => None,
    }
}

/// The position of a value that has the same hash as many others.
fn crowded(item: &Type, items: &[Data]) -> Option<usize> {
    if items.len() <= MOST_ALIKE {
        return None;
    }
    let mut hashes: Vec<((bool, u128), usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(at, data)| match data {
            Data::Value(value) => hash(item, value).map(|hash| (hash, at)),
            _ => None,
        })
        .collect();
    hashes.sort_unstable();
    hashes.windows(MOST_ALIKE + 1).find(|run| run[0].0 == run[MOST_ALIKE].0).map(|run| run[MOST_ALIKE].1)
}

/// Puts the values of a set in their order, and says which positions, as they
/// came, hold a value that stands earlier, or one that would make the set slow. A
/// list that has a value which already failed stays as it is.
pub fn arrange(item: &Type, items: &mut Vec<Data>) -> Vec<(usize, Fault)> {
    if let Some(at) = crowded(item, items) {
        let message = "has the same hash as many of the others, which only happens on purpose";
        return vec![(at, Fault::new("crowded", message))];
    }
    repeats(item, items).into_iter().map(|at| (at, Fault::new("duplicate", "is given twice"))).collect()
}

fn repeats(item: &Type, items: &mut Vec<Data>) -> Vec<usize> {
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
    use super::{MOST_ALIKE, PRIME, arrange, hash};
    use crate::types::{Data, Type};
    use crate::Value;

    fn texts(all: &[&str]) -> Vec<Data> {
        all.iter().map(|one| Data::Value(Value::Text((*one).into()))).collect()
    }

    /// `hash(UUID(...))` and `hash(Decimal(...))` of Python.
    const HASHES: [(Type, &str, i64); 8] = [
        (Type::Uuid, "00000000-0000-4000-8000-000000000001", 131_077),
        (Type::Uuid, "ffffffff-ffff-4fff-bfff-ffffffffffff", 2_305_843_009_213_333_564),
        (Type::Uuid, "12345678-9abc-4def-8123-456789abcdef", 1_352_761_232_071_736_687),
        (Type::Decimal, "12.50", 1_152_921_504_606_846_988),
        (Type::Decimal, "-0.001", -1_035_323_511_136_948_584),
        (Type::Decimal, "99999999999999999999999999.123456789", 1_752_307_958_941_270_013),
        (Type::Decimal, "0", 0),
        (Type::Decimal, "2305843009213693951", 0),
    ];

    fn places(ty: &Type, items: &mut Vec<Data>) -> Vec<usize> {
        arrange(ty, items).into_iter().map(|(at, _)| at).collect()
    }

    #[test]
    fn a_hash_is_the_one_of_python() {
        for (ty, text, wanted) in HASHES {
            let (negative, found) = hash(&ty, &Value::Text(text.into())).expect("a hash");
            let found = i64::try_from(found).expect("61 bits");
            assert_eq!(if negative { -found } else { found }, wanted, "{text}");
        }
    }

    #[test]
    fn many_values_of_one_hash_are_refused() {
        // Each multiple of the prime has the hash 0.
        let decimals = |many: usize| (1..=many as u128).map(|n| (n * PRIME).to_string()).collect::<Vec<_>>();
        let uuids = |many: usize| {
            let dashed = |t: String| [&t[..8], &t[8..12], &t[12..16], &t[16..20], &t[20..]].join("-");
            (1..=many as u128).map(|n| dashed(format!("{:032x}", n * PRIME))).collect::<Vec<_>>()
        };
        let of = |all: Vec<String>| all.iter().map(|one| Data::Value(Value::Text(one.as_str().into()))).collect::<Vec<_>>();
        for (ty, few, many) in [
            (Type::Decimal, decimals(MOST_ALIKE), decimals(MOST_ALIKE + 1)),
            (Type::Uuid, uuids(MOST_ALIKE), uuids(MOST_ALIKE + 1)),
        ] {
            assert!(arrange(&ty, &mut of(few)).is_empty());
            let found = arrange(&ty, &mut of(many));
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].1.rule, "crowded");
        }
        // Ordinary numbers are never held for that, and texts have no such hash.
        assert!(arrange(&Type::Decimal, &mut of((0..500).map(|n| format!("{n}.5")).collect())).is_empty());
        assert!(arrange(&Type::Date, &mut of(decimals(500))).is_empty());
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
                assert_eq!(places(&ty, &mut items), [1], "{pair:?}");
            } else {
                assert_eq!(places(&ty, &mut items), [2], "{pair:?}");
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
