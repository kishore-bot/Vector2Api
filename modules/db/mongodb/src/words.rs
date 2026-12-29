//! Text search and text patterns, the same words as 1.0.0: letters and digits,
//! without case. A user's text is always escaped before it is a pattern.

use std::sync::LazyLock;

use regex::Regex;
use v2_db::driver::Fault;

/// A longer pattern is refused by the server, so it is refused here with a reason.
const LONGEST: usize = 16_000;

/// Letters and numbers only, as Python's `[^\W_]+` of 1.0.0. `char::is_alphanumeric`
/// also takes vowel signs, so old rows in Indic or Thai text would not be found.
static WORD: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+").ok());

/// The words that a search compares.
pub(crate) fn words(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let Some(word) = WORD.as_ref() else { return Vec::new() };
    word.find_iter(&lower).map(|found| found.as_str().to_owned()).collect()
}

/// The pattern of `contains`, or of `starts_with` when `start` is set.
pub(crate) fn pattern(text: &str, start: bool) -> Result<String, Fault> {
    let escaped = regex::escape(text);
    if escaped.len() > LONGEST || text.contains('\0') {
        return Err(Fault::Form("the text to look for is too long or has a zero byte".into()));
    }
    Ok(if start { format!("^{escaped}") } else { escaped })
}

/// A pattern for one whole word: a `$text` phrase also matches inside a longer
/// word, such as "car" in "scared".
pub(crate) fn whole(word: &str) -> String {
    format!(r"(?<![\p{{L}}\p{{N}}]){}(?![\p{{L}}\p{{N}}])", regex::escape(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_letters_and_digits_without_case() {
        assert_eq!(words("A.b_c-12  Ünder"), ["a", "b", "c", "12", "ünder"]);
        // A vowel sign is neither a letter nor a number, so it ends a word.
        assert_eq!(words("\u{915}\u{93f}\u{924}"), ["\u{915}", "\u{924}"]);
    }

    #[test]
    fn a_pattern_is_plain_text() {
        assert_eq!(pattern("a.b*", true).ok().as_deref(), Some(r"^a\.b\*"));
        assert!(pattern("a\0b", false).is_err());
    }
}
