//! The address of an endpoint, checked when it is stored. The client checks the
//! addresses again after name lookup at every delivery, and connects to exactly
//! the checked one (`refuse_private`); it follows no redirect.

use v2_sdk::Error;

use crate::errors::invalid;
use crate::public_address::is_public;

const MOST_URL: usize = 2048;

/// The host and port of an allowed URL.
pub(crate) fn parse(url: &str) -> Result<(&str, u16), Error> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| invalid("give an address that starts with https://"))?;
    if url.len() > MOST_URL || !url.bytes().all(|b| b.is_ascii_graphic()) || url.contains(['\\', '#']) {
        return Err(invalid("give an address of at most 2048 visible ASCII characters, without \\ and #"));
    }
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().ok().filter(|port| *port > 0)),
        None => (authority, Some(443)),
    };
    let port = port.ok_or_else(|| invalid("give a port from 1 to 65535"))?;
    let plain = |label: &str| !label.is_empty() && label.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    let lower = host.to_ascii_lowercase();
    let last = lower.rsplit('.').next().unwrap_or("");
    // A last label of digits or 0x is an IP address in one of its spellings.
    let numeric = last.starts_with("0x") || last.bytes().all(|b| b.is_ascii_digit());
    let local = ["localhost", "local", "internal", "home", "lan"].contains(&last);
    if !host.contains('.') || !host.split('.').all(plain) || numeric || local {
        return Err(invalid("give the public host name of the endpoint: no IP address, user name or local name"));
    }
    Ok((host, port))
}

/// Also looks the name up: every address of it must be public.
pub(crate) async fn check(url: &str) -> Result<(), Error> {
    let (host, port) = parse(url)?;
    let found = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| invalid("the host name of the endpoint cannot be found; check the address"))?;
    let mut any = false;
    for address in found {
        if !is_public(address.ip()) {
            return Err(invalid("the host name points to a private or local address; give a public one"));
        }
        any = true;
    }
    if any { Ok(()) } else { Err(invalid("the host name of the endpoint has no address")) }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn only_https_to_a_public_name_is_taken() {
        assert_eq!(parse("https://hooks.example.com/a?b=1").unwrap(), ("hooks.example.com", 443));
        assert_eq!(parse("https://example.com:8443").unwrap().1, 8443);
        for wrong in [
            "http://example.com", "https://localhost/", "https://a.localhost/", "https://10.0.0.1/",
            "https://169.254.169.254/latest", "https://[::1]/", "https://127.1/", "https://0x7f.0x1/",
            "https://user@example.com/", "https://intranet/", "https://db.internal/", "https://example.com:0/",
        ] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }
}
