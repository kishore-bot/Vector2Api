//! Checks for text that becomes a header or an address. A line break or a NUL in
//! such a value could add a header or a command, so the check runs first and
//! refuses it. The check runs before trimming, as in 1.0.0.

use v2_sdk::Error;

/// Characters that may never be in a header value or an address.
fn is_control(c: char) -> bool {
    c.is_control()
}

/// Text for one header line: no control characters, at most `limit` characters.
pub(crate) fn one_line(value: &str, field: &str, limit: usize) -> Result<String, Error> {
    if value.chars().any(is_control) || value.trim().is_empty() || value.chars().count() > limit {
        return Err(bad(
            field,
            &format!("use one line of text up to {limit} characters, with no line breaks"),
        ));
    }
    Ok(value.trim().to_owned())
}

/// A bare ASCII address such as `name@example.com`. Display names are not accepted.
pub(crate) fn plain_address(value: &str, field: &str) -> Result<String, Error> {
    let text = one_line(value, field, 254)?;
    let (local, domain) = match text.split_once('@') {
        Some(parts) => parts,
        None => return Err(bad(field, "use a plain address such as name@example.com")),
    };
    let local_ok = !local.is_empty()
        && !local.starts_with('.')
        && !local.ends_with('.')
        && local
            .chars()
            .all(|c| c.is_ascii_graphic() && !" <>,;:\"()[]\\@".contains(c));
    let domain_ok = domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    if local_ok && domain_ok && !text.contains("..") {
        Ok(text)
    } else {
        Err(bad(
            field,
            "use a plain ASCII address such as name@example.com",
        ))
    }
}

/// A refusal of the message, with what to change. Nothing was sent.
pub(crate) fn bad(field: &str, rule: &str) -> Error {
    Error::refused("E_VALIDATION", format!("{field}: {rule}"))
}
