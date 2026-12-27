//! Reading the pairs of a section of vector.toml. A TOML array arrives as a list,
//! and a table inside a value as its TOML text. Every error names the section and
//! the key, and says what to write instead. It never holds the value: a value may
//! be a secret.

use std::ops::RangeInclusive;

use crate::args::Args;
use crate::error::Error;
use crate::value::Val;

/// A wrong section: `[place] ...`.
fn refuse(place: &str, message: impl std::fmt::Display) -> Error {
    Error::refused("bad_settings", format!("[{place}] {message}"))
}

/// The `[key, value]` pairs of a section. A null is left out, so its default
/// applies.
///
/// # Errors
/// The engine sent something that is not a list of pairs.
pub fn pairs(place: &str, args: Args<'_>) -> Result<Vec<(String, Val)>, Error> {
    match args.to_val() {
        Val::List(items) => pairs_of(place, items),
        _ => Err(broken(place)),
    }
}

fn pairs_of(place: &str, items: Vec<Val>) -> Result<Vec<(String, Val)>, Error> {
    let mut found = Vec::with_capacity(items.len());
    for item in items {
        let Val::List(pair) = item else { return Err(broken(place)) };
        match <[Val; 2]>::try_from(pair) {
            Ok([Val::Text(_), Val::Null]) => {}
            Ok([Val::Text(key), value]) => found.push((key, value)),
            _ => return Err(broken(place)),
        }
    }
    Ok(found)
}

fn broken(place: &str) -> Error {
    refuse(place, "arrived in an unknown form. Update vector2api and the module")
}

/// An entry of a kind: its name and its own pairs.
pub type Entry = (String, Vec<(String, Val)>);

/// The named entries of a kind, `[place.NAME]`, as the engine puts them in the
/// pair `entries`.
///
/// # Errors
/// The entries do not have that form.
pub fn entries(place: &str, value: Val) -> Result<Vec<Entry>, Error> {
    let Val::List(list) = value else { return Err(broken(place)) };
    list.into_iter()
        .map(|entry| {
            let Val::List(entry) = entry else { return Err(broken(place)) };
            let Ok([Val::Text(name), Val::List(items)]) = <[Val; 2]>::try_from(entry) else {
                return Err(broken(place));
            };
            let pairs = pairs_of(place, items)?;
            Ok((name, pairs))
        })
        .collect()
}

/// A text that is not empty.
///
/// # Errors
/// The value is something else.
pub fn text(place: &str, key: &str, value: Val) -> Result<String, Error> {
    match value {
        Val::Text(text) if !text.is_empty() => Ok(text),
        _ => Err(refuse(place, format_args!("{key} must be a text, such as {key} = \"...\""))),
    }
}

/// A whole number inside `range`.
///
/// # Errors
/// The value is something else, or outside the range.
pub fn int(place: &str, key: &str, value: &Val, range: RangeInclusive<i64>) -> Result<i64, Error> {
    match value {
        Val::Int(number) if range.contains(number) => Ok(*number),
        _ => Err(refuse(
            place,
            format_args!(
                "{key} must be a whole number from {} to {}, such as {key} = {}",
                range.start(),
                range.end(),
                range.start()
            ),
        )),
    }
}

/// A number inside `range`; a whole number counts too.
///
/// # Errors
/// The value is something else, or outside the range.
pub fn float(place: &str, key: &str, value: &Val, range: RangeInclusive<f64>) -> Result<f64, Error> {
    let found = match value {
        Val::Float(number) => Some(*number),
        Val::Int(number) => Some(*number as f64),
        _ => None,
    };
    found.filter(|number| range.contains(number)).ok_or_else(|| {
        let (low, high) = (range.start(), range.end());
        refuse(place, format_args!("{key} must be a number from {low} to {high}, such as {key} = {low}"))
    })
}

/// `true` or `false`.
///
/// # Errors
/// The value is something else.
pub fn bool(place: &str, key: &str, value: &Val) -> Result<bool, Error> {
    match value {
        Val::Bool(flag) => Ok(*flag),
        _ => Err(refuse(place, format_args!("{key} must be true or false, such as {key} = true"))),
    }
}

/// A list of texts, none of them empty. The list itself may be empty.
///
/// # Errors
/// The value is something else.
pub fn texts(place: &str, key: &str, value: Val) -> Result<Vec<String>, Error> {
    let wrong = || refuse(place, format_args!("{key} must be a list of texts, such as {key} = [\"...\"]"));
    let Val::List(items) = value else { return Err(wrong()) };
    items
        .into_iter()
        .map(|item| match item {
            Val::Text(text) if !text.is_empty() => Ok(text),
            _ => Err(wrong()),
        })
        .collect()
}

/// The refusal of a key that the section does not have. `known` lists the keys.
#[must_use]
pub fn unknown(place: &str, key: &str, known: &[&str]) -> Error {
    refuse(place, format_args!("has {key}, which is not a setting. Remove it, or use one of: {}", known.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_reader_takes_its_form_and_names_the_key_without_the_value() {
        let list = Val::list([Val::from("a"), Val::from("b")]);
        assert_eq!(texts("x", "tools", list).expect("texts"), ["a", "b"]);
        for wrong in [Val::from("[\"a\"]"), Val::list([Val::Int(1)]), Val::list([Val::from("")])] {
            let error = texts("x", "tools", wrong).expect_err("not a list of texts");
            assert!(error.message().starts_with("[x] tools must be a list"), "{}", error.message());
        }
        assert_eq!(int("x", "n", &Val::Int(3), 1..=5).expect("in range"), 3);
        assert!(int("x", "n", &Val::Int(9), 1..=5).is_err());
        assert_eq!(float("x", "f", &Val::Int(2), 0.0..=3.0).expect("whole"), 2.0);
        assert!(bool("x", "b", &Val::from("true")).is_err());
        let error = text("x", "password", Val::list([Val::from("hunter2")])).expect_err("a list");
        assert!(!error.message().contains("hunter2"));
    }

    #[test]
    fn a_null_pair_is_left_out_and_entries_are_pairs_again() {
        let pair = |key: &str, value: Val| Val::list([Val::from(key), value]);
        let items = vec![pair("a", Val::Null), pair("b", Val::Int(1))];
        assert_eq!(pairs_of("x", items.clone()).expect("pairs"), [("b".to_owned(), Val::Int(1))]);
        let one = Val::list([Val::from("google"), Val::List(items)]);
        let found = entries("x", Val::list([one])).expect("entries");
        assert_eq!(found[0].0, "google");
        assert!(entries("x", Val::Int(1)).is_err());
    }
}
