//! How old a login may be, as an app and a module write it.

/// `"30s"`, `"5m"`, `"12h"` or `"7d"` as seconds, for the age of a login.
pub fn login_age(text: &str) -> Option<u32> {
    let unit = match text.as_bytes().last()? {
        b's' => 1,
        b'm' => 60,
        b'h' => 3600,
        b'd' => 86_400,
        _ => return None,
    };
    let digits = &text[..text.len() - 1];
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u32>().ok()?.checked_mul(unit).filter(|s| (1..=30 * 86_400).contains(s))
}
