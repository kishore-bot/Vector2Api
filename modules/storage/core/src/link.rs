//! Read links: `PREFIX?t=FOLDER&p=PATH&e=EXPIRES&s=SIGNATURE`. Anyone with the
//! link may read the file until it expires, and only that file of that storage
//! entry: the signature covers the entry's name, so two entries with one key do
//! not take each other's links. A link signed without it, as 1.0.0 and earlier
//! releases made them, is taken until it expires.

use v2_sdk::Error;

use crate::query;
use crate::sign;

/// One file, as a signed link names it.
#[derive(Debug, PartialEq, Eq)]
pub struct Target {
    pub folder: String,
    pub path: String,
}

/// The signed text. No `prefix` starts as `link-v2`, so the two forms never meet.
fn message(entry: Option<&str>, prefix: &str, folder: &str, path: &str, expires: u64) -> String {
    match entry {
        Some(entry) => format!("link-v2\n{entry}\n{prefix}\n{folder}\n{path}\n{expires}"),
        None => format!("{prefix}\n{folder}\n{path}\n{expires}"),
    }
}

/// The link to `folder/path`, valid until `expires`. `path` must already be checked.
pub fn make(key: &[u8], entry: &str, prefix: &str, folder: &str, path: &str, expires: u64) -> Result<String, Error> {
    let signature = sign::sign(key, message(Some(entry), prefix, folder, path, expires).as_bytes())?;
    Ok(format!("{prefix}?t={folder}&p={}&e={expires}&s={signature}", query::encode_path(path)))
}

/// Checks a link made by `make`. Refused when it is forged, changed, not of this
/// kind, or expired at `now` (seconds since 1970).
pub fn read(key: &[u8], entry: &str, prefix: &str, link: &str, now: u64) -> Result<Target, Error> {
    let rest = link.strip_prefix(prefix).and_then(|tail| tail.strip_prefix('?')).ok_or_else(query::not_valid)?;
    let values = query::values(rest, &["t", "p", "e", "s"])?;
    let (folder, raw_path, text, signature) = (values[0], values[1], values[2], values[3]);
    if !query::folder_ok(folder) {
        return Err(query::not_valid());
    }
    let path = query::decode_path(raw_path).ok_or_else(query::not_valid)?;
    let expires = query::expiry(text)?;
    let signed = |entry| sign::verify(key, message(entry, prefix, folder, &path, expires).as_bytes(), signature);
    if !(signed(Some(entry))? || signed(None)?) {
        return Err(query::not_valid());
    }
    if now >= expires {
        return Err(query::expired());
    }
    Ok(Target { folder: folder.to_owned(), path })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";
    const T: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn a_link_is_for_its_entry_and_an_old_one_is_still_taken() {
        let link = make(KEY, "photos", "/files", T, "a.txt", 100).expect("a link");
        assert_eq!(read(KEY, "photos", "/files", &link, 1).expect("valid").path, "a.txt");
        assert!(read(KEY, "papers", "/files", &link, 1).is_err());
        let old = sign::sign(KEY, format!("/files\n{T}\na.txt\n100").as_bytes()).expect("signed");
        let old = format!("/files?t={T}&p=a.txt&e=100&s={old}");
        assert_eq!(read(KEY, "papers", "/files", &old, 1).expect("an old link").path, "a.txt");
        assert!(read(KEY, "papers", "/files", &old, 100).is_err());
    }

    #[test]
    fn a_share_link_is_for_its_entry() {
        use crate::share;
        let link = share::make(KEY, "photos", "/files/share", T, "a.txt", 100).expect("a link");
        assert!(share::read(KEY, "photos", "/files/share", &link, 1).is_ok());
        assert!(share::read(KEY, "papers", "/files/share", &link, 1).is_err());
    }
}
