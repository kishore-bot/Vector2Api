//! The text of a link: `PREFIX?name=value&...`. Names come in one fixed order,
//! so a link with an extra or moved field is refused, never guessed at.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use v2_sdk::Error;

use crate::error::{forbidden, invalid};

/// What is left as it is in a path inside a link: letters, digits and `-._~/`.
const PATH: &AsciiSet = &NON_ALPHANUMERIC.remove(b'/').remove(b'-').remove(b'.').remove(b'_').remove(b'~');

/// The path in a link, percent-encoded. The folders stay as `/`.
pub fn encode_path(path: &str) -> String {
    utf8_percent_encode(path, PATH).to_string()
}

/// The values of a query in the given order. `rest` is the text after the `?`.
/// Any other set of names, or a repeated one, is refused as not valid.
pub fn values<'a>(rest: &'a str, names: &[&str]) -> Result<Vec<&'a str>, Error> {
    let pairs: Vec<(&str, &str)> = rest.split('&').filter_map(|pair| pair.split_once('=')).collect();
    if pairs.len() != names.len() || pairs.iter().zip(names).any(|((name, _), want)| name != want) {
        return Err(not_valid());
    }
    Ok(pairs.into_iter().map(|(_, value)| value).collect())
}

/// The path of a link, decoded. `None` when the text is not valid UTF-8.
pub fn decode_path(raw: &str) -> Option<String> {
    percent_decode_str(raw).decode_utf8().ok().map(|text| text.into_owned())
}

/// A tenant folder is 64 lower-case hex digits, as `tenant_folder` makes it.
pub fn folder_ok(folder: &str) -> bool {
    folder.len() == 64 && folder.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The expiry of a link: whole seconds since 1970, 1 to 12 digits.
pub fn expiry(text: &str) -> Result<u64, Error> {
    if text.is_empty() || text.len() > 12 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(not_valid());
    }
    text.parse().map_err(|_| not_valid())
}

/// The one refusal for every link that is forged, changed or not of this kind.
/// It says nothing about which part was wrong.
pub fn not_valid() -> Error {
    forbidden("the link is not valid")
}

/// A link that has passed its signature but is too old.
pub fn expired() -> Error {
    forbidden("the link has expired")
}

/// A time for a link that is zero or above the limit of `[storage]`.
pub fn bad_seconds(max: u64) -> Error {
    invalid(format!("expires must be above 0 and at most {max} seconds"))
}
