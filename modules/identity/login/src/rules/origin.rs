//! Web origins: `https://host` with an optional port, nothing more.

fn host(origin: &str) -> Option<&str> {
    let rest = origin.strip_prefix("https://")?;
    let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
        let (address, after) = v6.split_once(']')?;
        let ok = |b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b':' | b'.');
        if address.is_empty() || !address.bytes().all(ok) {
            return None;
        }
        match after.strip_prefix(':') {
            Some(port) if !port.is_empty() => (address, port),
            None if after.is_empty() => (address, ""),
            _ => return None,
        }
    } else {
        let (host, port) = rest.split_once(':').unwrap_or((rest, ""));
        let ok = |b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-');
        if host.is_empty() || !host.bytes().all(ok) || rest.ends_with(':') {
            return None;
        }
        (host, port)
    };
    (port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit())).then_some(host)
}

pub(crate) fn valid(origin: &str) -> bool {
    host(origin).is_some()
}

/// Whether the origin is of the host `site` or of a host below it.
pub(crate) fn belongs_to(origin: &str, site: &str) -> bool {
    host(origin)
        .is_some_and(|host| host == site || host.strip_suffix(site).is_some_and(|below| below.ends_with('.')))
}
