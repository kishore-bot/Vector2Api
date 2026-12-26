//! The stored form of a username, as in 1.0.0: NFKC, lower case, no spaces around it.

use unicode_normalization::UnicodeNormalization as _;

pub(crate) const WRONG: &str =
    "username: 1 to 64 letters, digits, dots, dashes, underscores, @ or +, starting with a letter or digit";

pub(crate) fn normalize(username: &str) -> Option<String> {
    if username.len() > 1024 {
        return None;
    }
    let normal: String = username.nfkc().collect();
    // The sharp s is the one letter that folds to ASCII and that lower case keeps.
    let name = normal.trim().to_lowercase().replace('ß', "ss");
    let inner = |b: u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'@' | b'+' | b'-');
    let good = (1..=64).contains(&name.len())
        && matches!(name.as_bytes()[0], b'a'..=b'z' | b'0'..=b'9')
        && name.bytes().all(inner);
    good.then_some(name)
}
