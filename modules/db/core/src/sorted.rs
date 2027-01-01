//! The key of a `Sorted()` text: bytes that compare as people order words, made
//! by `icu_collator` in the root order, written as lowercase hex so that every
//! database sorts it the same. A hidden column beside the field holds it.
//!
//! When a new `icu_collator` orders otherwise, the number in
//! [`crate::model::SORTED`] goes up, and `migrate` makes and fills a new column.

use std::fmt::Write;
use std::sync::OnceLock;

use icu_collator::options::{CollatorOptions, Strength};
use icu_collator::{CollatorBorrowed, CollatorPreferences};

/// The most characters of a stored key: an indexed text of MySQL has 255.
pub const MOST_KEY: usize = 240;

/// The most characters of a text that the key is made of, so a text of 8 MB
/// costs nothing. Far more than a key can hold, because some characters (marks,
/// signs without a width) add nothing to it.
const MOST_READ: usize = 1_000;

/// One for the process, made at the first key: an app without a `Sorted()`
/// field never makes it.
fn collator() -> Option<&'static CollatorBorrowed<'static>> {
    static ROOT: OnceLock<Option<CollatorBorrowed<'static>>> = OnceLock::new();
    ROOT.get_or_init(|| {
        let mut options = CollatorOptions::default();
        options.strength = Some(Strength::Tertiary);
        CollatorBorrowed::try_new(CollatorPreferences::default(), options).ok()
    })
    .as_ref()
}

fn cut(text: &str) -> &str {
    text.char_indices().nth(MOST_READ).map_or(text, |(end, _)| &text[..end])
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing into a `String` does not fail.
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// The key of a text. None when the collator cannot be made from its own data.
#[must_use]
pub fn key(text: &str) -> Option<String> {
    let mut bytes = Vec::new();
    collator()?.write_sort_key_to(cut(text), &mut bytes).ok()?;
    bytes.truncate(MOST_KEY / 2);
    Some(hex(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str) -> String {
        key(text).expect("a key")
    }

    #[test]
    fn words_stand_as_people_order_them_and_no_byte_order_does() {
        let wanted = [
            "", "_x", "10", "9", "\u{c5}ngstr\u{f6}m", "ann", "ann ", "\u{c4}pfel", "apple", "Apple", "banana",
            "emil", "\u{c9}mile", "O'Neil", "strasse", "stra\u{df}e", "Zebra", "zoo", "\u{65e5}\u{672c}",
        ];
        let mut sorted = wanted;
        sorted.reverse();
        sorted.sort_by_key(|word| of(word));
        assert_eq!(sorted, wanted);
        for pair in wanted.windows(2) {
            assert!(of(pair[0]) < of(pair[1]), "{:?} before {:?}", pair[0], pair[1]);
        }
    }

    #[test]
    fn the_key_is_lowercase_hex_and_has_at_most_240_characters() {
        for text in ["", "a", "Zebra", &"w".repeat(10_000), &"\u{65e5}".repeat(10_000)] {
            let found = of(text);
            assert!(found.len() <= MOST_KEY, "{}", found.len());
            assert!(found.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')), "{found}");
        }
        assert_eq!(MOST_KEY, 240);
        assert_eq!(of(&"w".repeat(10_000)).len(), 240);
    }

    #[test]
    fn a_long_text_is_cut_before_its_key_is_made_and_the_key_stays_the_same() {
        let long = "Caf\u{e9} au lait, ".repeat(2_000);
        let mut whole = Vec::new();
        collator().expect("collator").write_sort_key_to(&long, &mut whole).expect("key");
        assert_eq!(of(&long), hex(&whole[..MOST_KEY / 2]));
        assert!(cut(&long).len() < long.len());
        assert_eq!(cut("\u{e9}\u{e9}"), "\u{e9}\u{e9}");
    }

    #[test]
    fn equal_beginnings_give_equal_keys_and_the_row_key_decides() {
        let start = "x".repeat(2_000);
        assert_eq!(of(&format!("{start}a")), of(&format!("{start}b")));
        assert_eq!(of("same"), of("same"));
        assert_ne!(of("ann"), of("ann "));
    }
}
