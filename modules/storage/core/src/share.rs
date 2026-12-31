//! Share links: like read links, but made for a caller with `files:share`, and
//! signed with a text that starts with `share-v2` and the name of the entry, so a
//! read link never checks as a share, nor the other way round. A `share-v1` link
//! of an earlier release, without the name, is taken until it expires. Only the
//! permission `read` exists.

use v2_sdk::Error;

use crate::link::Target;
use crate::query;
use crate::sign;

/// The one permission a share link grants.
pub const READ: &str = "read";

fn message(entry: Option<&str>, folder: &str, path: &str, expires: u64) -> String {
    match entry {
        Some(entry) => format!("share-v2\n{entry}\n{folder}\n{path}\n{expires}\n{READ}"),
        None => format!("share-v1\n{folder}\n{path}\n{expires}\n{READ}"),
    }
}

/// The share link to `folder/path`, valid until `expires`. `path` must already be checked.
pub fn make(key: &[u8], entry: &str, prefix: &str, folder: &str, path: &str, expires: u64) -> Result<String, Error> {
    let signature = sign::sign(key, message(Some(entry), folder, path, expires).as_bytes())?;
    Ok(format!(
        "{prefix}?t={folder}&p={}&e={expires}&m={READ}&s={signature}",
        query::encode_path(path)
    ))
}

/// Checks a share link made by `make`. `prefix` is the share prefix, with `/share`.
pub fn read(key: &[u8], entry: &str, prefix: &str, link: &str, now: u64) -> Result<Target, Error> {
    let rest = link.strip_prefix(prefix).and_then(|tail| tail.strip_prefix('?')).ok_or_else(query::not_valid)?;
    let values = query::values(rest, &["t", "p", "e", "m", "s"])?;
    let (folder, raw_path, text, granted, signature) = (values[0], values[1], values[2], values[3], values[4]);
    if !query::folder_ok(folder) {
        return Err(query::not_valid());
    }
    let path = query::decode_path(raw_path).ok_or_else(query::not_valid)?;
    let expires = query::expiry(text)?;
    let signed = |entry| sign::verify(key, message(entry, folder, &path, expires).as_bytes(), signature);
    if !(signed(Some(entry))? || signed(None)?) {
        return Err(query::not_valid());
    }
    if granted != READ {
        return Err(query::not_valid());
    }
    if now >= expires {
        return Err(query::expired());
    }
    Ok(Target { folder: folder.to_owned(), path })
}
