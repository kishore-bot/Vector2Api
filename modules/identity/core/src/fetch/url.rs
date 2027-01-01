//! Which addresses of a provider are accepted.

use std::net::IpAddr;

use crate::error::Setup;

const MAX_URL: usize = 2048;

/// An HTTPS URL without user name or fragment. With `dev`, also plain HTTP to a
/// loopback address.
///
/// # Errors
/// Any other URL.
pub fn checked_url(url: &str, dev: bool) -> Result<(), Setup> {
    let bad = Setup("a provider URL must be https, without a user name or #. Plain http works only to localhost in dev");
    if url.len() > MAX_URL || !url.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\' | b'#')) {
        return Err(bad);
    }
    let (scheme, rest) = url.split_once("://").ok_or(bad)?;
    let authority = &rest[..rest.find(['/', '?']).unwrap_or(rest.len())];
    if authority.is_empty() || authority.contains('@') {
        return Err(bad);
    }
    let host = match authority.strip_prefix('[') {
        // Only a port may follow the bracket.
        Some(v6) => match v6.split_once(']').ok_or(bad)? {
            (host, after) if after.is_empty() || after.starts_with(':') => host,
            _ => return Err(bad),
        },
        None => authority.split(':').next().unwrap_or(""),
    };
    let loopback = host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    match scheme {
        "https" if !host.is_empty() => Ok(()),
        "http" if dev && loopback => Ok(()),
        _ => Err(bad),
    }
}
