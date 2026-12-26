//! What a client may search for. The limits are those of 1.0.0, and they hold
//! for every database.

/// The most characters of a search text.
pub const MOST_SEARCH_CHARS: usize = 200;
/// The most words of a search text.
pub const MOST_SEARCH_WORDS: usize = 16;

/// The words of a text: runs of letters and digits. Case is the caller's matter.
pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty())
}

/// What is wrong with a search text, or None when it may be searched for.
#[must_use]
pub fn refusal(text: &str) -> Option<String> {
    let long = text.chars().nth(MOST_SEARCH_CHARS).is_some();
    if long || words(text).nth(MOST_SEARCH_WORDS).is_some() {
        return Some(format!(
            "the search text is too long: send up to {MOST_SEARCH_WORDS} words and {MOST_SEARCH_CHARS} characters"
        ));
    }
    None
}
