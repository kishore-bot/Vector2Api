//! Read links: `PREFIX?t=FOLDER&p=PATH&e=EXPIRES&s=SIGNATURE`. Anyone with the
//! link may read the file until it expires, and only that file. The message that
//! is signed is the same text as 1.0.0 made, so the two agree on what is signed.

use v2_sdk::Error;

use crate::query;
use crate::sign;

/// One file, as a signed link names it.
#[derive(Debug, PartialEq, Eq)]
pub struct Target {
    pub folder: String,
    pub path: String,
}

fn message(prefix: &str, folder: &str, path: &str, expires: u64) -> String {
    format!("{prefix}\n{folder}\n{path}\n{expires}")
}

/// The link to `folder/path`, valid until `expires`. `path` must already be checked.
pub fn make(key: &[u8], prefix: &str, folder: &str, path: &str, expires: u64) -> Result<String, Error> {
    let signature = sign::sign(key, message(prefix, folder, path, expires).as_bytes())?;
    Ok(format!("{prefix}?t={folder}&p={}&e={expires}&s={signature}", query::encode_path(path)))
}

/// Checks a link made by `make`. Refused when it is forged, changed, not of this
/// kind, or expired at `now` (seconds since 1970).
pub fn read(key: &[u8], prefix: &str, link: &str, now: u64) -> Result<Target, Error> {
    let rest = link.strip_prefix(prefix).and_then(|tail| tail.strip_prefix('?')).ok_or_else(query::not_valid)?;
    let values = query::values(rest, &["t", "p", "e", "s"])?;
    let (folder, raw_path, text, signature) = (values[0], values[1], values[2], values[3]);
    if !query::folder_ok(folder) {
        return Err(query::not_valid());
    }
    let path = query::decode_path(raw_path).ok_or_else(query::not_valid)?;
    let expires = query::expiry(text)?;
    if !sign::verify(key, message(prefix, folder, &path, expires).as_bytes(), signature)? {
        return Err(query::not_valid());
    }
    if now >= expires {
        return Err(query::expired());
    }
    Ok(Target { folder: folder.to_owned(), path })
}
