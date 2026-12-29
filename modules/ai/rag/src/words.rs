//! The words of a question, as the search by words takes them. Each becomes a
//! query of its own, so a chunk needs only one of them.

/// A long question has more; the codes and numbers are kept first.
const MOST: usize = 64;

/// The words without punctuation around them, each once. The operators of a web
/// search go too: a leading `-` would ask for every chunk without the word, and
/// `or` alone is no word.
pub(crate) fn terms(question: &str) -> Vec<String> {
    let inside = |one: char| one.is_alphanumeric() || one == '_';
    let mut seen = std::collections::HashSet::new();
    let mut found: Vec<String> = question
        .split(|one: char| one.is_whitespace() || one == '"')
        .map(|word| word.trim_matches(|one: char| !inside(one)).to_lowercase())
        .filter(|word| !word.is_empty() && word != "or" && seen.insert(word.clone()))
        .collect();
    // A stable sort: codes and numbers first, the rest in their order.
    found.sort_by_key(|word| !word.contains(|one: char| one.is_ascii_digit() || one == '_'));
    found.truncate(MOST);
    found
}

#[cfg(test)]
mod tests {
    use super::{MOST, terms};

    #[test]
    fn operators_and_punctuation_go_and_codes_come_first() {
        assert_eq!(terms("How do I reset the XR-200? (-the) \"E_CONFLICT\" or"), [
            "xr-200", "e_conflict", "how", "do", "i", "reset", "the"
        ]);
        assert!(terms("?! - \"").is_empty());
    }

    #[test]
    fn a_long_question_is_cut_and_keeps_its_codes() {
        let long: Vec<String> = (0..100).map(|at| format!("w{}", "a".repeat(at + 1))).collect();
        let found = terms(&format!("{} XR-200", long.join(" ")));
        assert_eq!((found.len(), found[0].as_str()), (MOST, "xr-200"));
    }
}
