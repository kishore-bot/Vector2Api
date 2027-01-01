//! From an address to the storage path, and back.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use v2_sdk::Error;

/// The folder of the parts of unfinished uploads. Each belongs to one user, so
/// WebDAV neither shows nor touches it.
pub(crate) const PARTS: &str = "_uploads";

/// The longest path storage takes, in bytes. Checked here too: a lock holds its
/// path without asking storage.
const MAX_PATH: usize = 512;

const KEPT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

fn invalid(message: &str) -> Error {
    Error::refused("E_VALIDATION", message)
}

/// A decoded path below the WebDAV folder, checked: "" is the root folder.
pub(crate) fn checked(rest: &str) -> Result<String, Error> {
    let rest = rest.trim_matches('/');
    if rest.len() > MAX_PATH {
        return Err(invalid("the path is too long"));
    }
    if !rest.is_empty() {
        let bad = |part: &str| {
            part.is_empty() || part.starts_with('.') || part.contains(['\\', ':']) || part.chars().any(char::is_control)
        };
        if rest.split('/').any(bad) {
            return Err(invalid("a name is empty, starts with a dot or holds \\ or :"));
        }
    }
    if rest.split('/').next().is_some_and(|first| first.eq_ignore_ascii_case(PARTS)) {
        return Err(Error::refused("E_FORBIDDEN", "the folder of unfinished uploads is not shared"));
    }
    Ok(rest.to_owned())
}

/// The storage path of a `Destination` under `prefix`. It is percent-decoded once,
/// then checked, so `%2e%2e` is refused. It may be a whole URL; another host is
/// refused.
pub(crate) fn key_of(prefix: &str, target: &str, host: Option<&str>) -> Result<String, Error> {
    let mut path = target;
    if let Some((scheme, rest)) = target.split_once("://") {
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return Err(invalid("the destination must be an http or https URL, or a path"));
        }
        let (authority, tail) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        if host.is_some_and(|host| !authority.eq_ignore_ascii_case(host)) {
            return Err(Error::refused("E_FORBIDDEN", "the destination is on another host"));
        }
        path = tail;
    }
    let path = path.split(['?', '#']).next().unwrap_or("");
    let rest = path
        .strip_prefix(prefix)
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        .ok_or_else(|| Error::refused("E_NOT_FOUND", "this path is not under the WebDAV folder"))?;
    let rest = percent_decode_str(rest).decode_utf8().map_err(|_| invalid("the path is not valid UTF-8"))?;
    checked(&rest)
}

/// The address of `key`, with a `/` at the end for a folder.
pub(crate) fn href(prefix: &str, key: &str, folder: bool) -> String {
    if key.is_empty() {
        return format!("{prefix}/");
    }
    let parts: Vec<String> = key.split('/').map(|part| utf8_percent_encode(part, KEPT).to_string()).collect();
    let end = if folder { "/" } else { "" };
    format!("{prefix}/{}{end}", parts.join("/"))
}
