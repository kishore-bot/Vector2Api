//! The host of an address, read strictly: what cannot be read is refused.

use std::net::{Ipv4Addr, Ipv6Addr};

#[derive(Debug, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    /// The host is this computer.
    pub local: bool,
}

pub fn read(url: &str) -> Result<Target, String> {
    let wrong = || format!("{url:?} is not an address such as https://localhost:8443");
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(wrong)?;
    if url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(wrong());
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    // `https://localhost@other.host` goes to the other host.
    if authority.contains('@') {
        return Err(format!(
            "{url:?} holds a user name. Write the address without it"
        ));
    }
    let (host, port) = match authority.strip_prefix('[') {
        Some(six) => {
            let (host, tail) = six.split_once(']').ok_or_else(wrong)?;
            (
                host,
                tail.strip_prefix(':')
                    .or(tail.is_empty().then_some(""))
                    .ok_or_else(wrong)?,
            )
        }
        None => authority.split_once(':').unwrap_or((authority, "")),
    };
    if host.is_empty() || (!port.is_empty() && port.parse::<u16>().is_err()) {
        return Err(wrong());
    }
    let local = host.eq_ignore_ascii_case("localhost")
        || host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
        || host.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback());
    Ok(Target {
        host: host.to_string(),
        local,
    })
}

#[cfg(test)]
mod tests {
    use super::read;

    #[test]
    fn only_this_computer_is_local() {
        for url in [
            "https://localhost:8443",
            "http://127.0.0.2/a",
            "https://[::1]:9",
        ] {
            assert!(read(url).expect(url).local, "{url}");
        }
        for url in [
            "https://localhost.evil.com",
            "https://10.0.0.1",
            "https://evil.com/?h=localhost",
        ] {
            assert!(!read(url).expect(url).local, "{url}");
        }
    }

    #[test]
    fn a_trick_is_refused() {
        for url in [
            "https://localhost@evil.com",
            "https://localhost:80@evil.com",
            "https://evil.com\\@localhost",
            "file:///etc",
            "https://",
            "https://[::1]x",
            "https://a:99999",
        ] {
            assert!(read(url).is_err(), "{url}");
        }
    }
}
