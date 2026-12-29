//! The normal form of a target URI (RFC 3986, sections 6.2.2 and 6.2.3), so that
//! the `htu` of a proof and the address of the server compare as texts.

/// `scheme://host[:port]` in normal form. `None`: not an http or https address
/// of that form, or one with a user name, a path or a query.
#[must_use]
pub fn normal_origin(text: &str) -> Option<String> {
    let (origin, rest) = split(text)?;
    matches!(rest, "" | "/").then_some(origin)
}

/// The whole address in normal form, without query and fragment.
#[must_use]
pub fn normal_url(text: &str) -> Option<String> {
    let (mut origin, rest) = split(text)?;
    let path = rest.split(['?', '#']).next().unwrap_or("");
    origin.push_str(&normal_path(path)?);
    Some(origin)
}

/// The origin in normal form, and what follows it as written.
fn split(text: &str) -> Option<(String, &str)> {
    if text.len() > 2048 || !text.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    let (scheme, rest) = text.split_once("://")?;
    let (scheme, usual) = match scheme.to_ascii_lowercase().as_str() {
        "https" => ("https", 443),
        "http" => ("http", 80),
        _ => return None,
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, rest) = rest.split_at(end);
    // The port stands after the last colon that is not inside [..] of IPv6.
    let (host, port) = match authority.rfind(':') {
        Some(at) if !authority[at..].contains(']') => (&authority[..at], &authority[at + 1..]),
        _ => (authority, ""),
    };
    let bracketed = host.starts_with('[') && host.ends_with(']');
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_');
    let good = match bracketed {
        true => host[1..host.len() - 1].bytes().all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.')),
        false => !host.is_empty() && host.bytes().all(plain),
    };
    if !good {
        return None;
    }
    let port = match port {
        "" => usual,
        digits if digits.bytes().all(|b| b.is_ascii_digit()) => digits.parse::<u16>().ok()?,
        _ => return None,
    };
    let mut origin = format!("{scheme}://{}", host.to_ascii_lowercase());
    if port != usual {
        origin.push_str(&format!(":{port}"));
    }
    Some((origin, rest))
}

/// Percent codes in capitals, those of unreserved characters as the character
/// itself (never of a reserved one such as `%2F`), and no `.` or `..` segments.
fn normal_path(path: &str) -> Option<String> {
    let mut plain = String::with_capacity(path.len() + 1);
    let bytes = path.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'%' {
            plain.push(char::from(bytes[at]));
            at += 1;
            continue;
        }
        let pair = bytes.get(at + 1..at + 3)?;
        if !pair.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let value = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
        if value.is_ascii_alphanumeric() || matches!(value, b'-' | b'.' | b'_' | b'~') {
            plain.push(char::from(value));
        } else {
            plain.push_str(&format!("%{value:02X}"));
        }
        at += 3;
    }
    if plain.is_empty() {
        return Some("/".into());
    }
    let plain = plain.strip_prefix('/')?;
    let mut kept: Vec<&str> = Vec::new();
    let mut parts = plain.split('/').peekable();
    while let Some(part) = parts.next() {
        match part {
            "." | ".." => {
                if part == ".." {
                    kept.pop();
                }
                // A dot segment at the end leaves the slash before it.
                if parts.peek().is_none() {
                    kept.push("");
                }
            }
            part => kept.push(part),
        }
    }
    Some(format!("/{}", kept.join("/")))
}
