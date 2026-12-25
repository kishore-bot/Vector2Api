//! Who sent a request. Behind a proxy the socket peer is the proxy, so the
//! forwarding header of a trusted proxy names the client.
//!
//! The header is read from the right: each trusted proxy appended the address it
//! saw, and everything left of the first untrusted address may be made up.

use std::net::{IpAddr, SocketAddr};

use http::{HeaderMap, HeaderName, header};

/// An address block such as `10.0.0.0/8`. One address alone is a block of one.
#[derive(Debug, Clone, Copy)]
pub struct Network {
    base: IpAddr,
    bits: u32,
}

impl Network {
    pub fn parse(text: &str) -> Option<Self> {
        let (base, bits) = match text.split_once('/') {
            Some((base, bits)) => (base, Some(bits)),
            None => (text, None),
        };
        let base: IpAddr = base.parse().ok()?;
        let width = if base.is_ipv4() { 32 } else { 128 };
        let bits = match bits {
            Some(bits) => bits.parse().ok().filter(|bits| *bits <= width)?,
            None => width,
        };
        Some(Self { base, bits })
    }

    fn contains(&self, address: IpAddr) -> bool {
        // The leading bits that differ, with both addresses at the same width.
        let same = match (self.base, address) {
            (IpAddr::V4(a), IpAddr::V4(b)) => (a.to_bits() ^ b.to_bits()).leading_zeros(),
            (IpAddr::V6(a), IpAddr::V6(b)) => (a.to_bits() ^ b.to_bits()).leading_zeros(),
            _ => return false,
        };
        same >= self.bits
    }
}

/// The proxies in front of the server, and the one header they write. Only one
/// is read: a proxy that writes one passes the other on as the client sent it.
#[derive(Debug)]
pub struct Proxies {
    trusted: Vec<Network>,
    standard: bool,
}

impl Proxies {
    /// `header` is `x-forwarded-for` or `forwarded`.
    pub fn new(trusted: Vec<Network>, header: &str) -> Option<Self> {
        let standard = match header {
            "forwarded" => true,
            "x-forwarded-for" => false,
            _ => return None,
        };
        Some(Self { trusted, standard })
    }

    /// Whether `address` is one of the trusted proxies.
    pub fn trusts(&self, address: IpAddr) -> bool {
        self.trusted.iter().any(|network| network.contains(address))
    }

    /// The first address, from the peer leftwards, that is not a trusted proxy.
    /// A part that cannot be read ends the search, so nothing left of it counts.
    pub fn client(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let mut client = peer.to_canonical();
        if !self.trusts(client) {
            return client;
        }
        let name = if self.standard {
            header::FORWARDED
        } else {
            HeaderName::from_static("x-forwarded-for")
        };
        // Repeated header lines are one list, in the order they came.
        for line in headers.get_all(name).iter().rev() {
            for part in line.as_bytes().rsplit(|b| *b == b',') {
                let Some(address) = std::str::from_utf8(part).ok().and_then(|p| self.hop(p)) else {
                    return client;
                };
                client = address;
                if !self.trusts(client) {
                    return client;
                }
            }
        }
        client
    }

    fn hop(&self, part: &str) -> Option<IpAddr> {
        if !self.standard {
            return address(part.trim());
        }
        let value = part.split(';').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            key.trim()
                .eq_ignore_ascii_case("for")
                .then_some(value.trim())
        })?;
        let unquoted = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
        address(unquoted.unwrap_or(value))
    }
}

/// `1.2.3.4`, `1.2.3.4:80`, `2001:db8::1`, `[2001:db8::1]` or `[2001:db8::1]:80`.
fn address(text: &str) -> Option<IpAddr> {
    let bare = text.strip_prefix('[').and_then(|t| t.strip_suffix(']'));
    text.parse::<IpAddr>()
        .ok()
        .or_else(|| text.parse::<SocketAddr>().ok().map(|a| a.ip()))
        .or_else(|| bare?.parse().ok())
        .map(|a| a.to_canonical())
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;

    use super::*;

    fn found(header: &str, peer: &str, lines: &[&str]) -> String {
        let trusted = ["10.0.0.0/8", "fd00::/8"].map(|n| Network::parse(n).unwrap());
        let proxies = Proxies::new(trusted.to_vec(), header).unwrap();
        let mut headers = HeaderMap::new();
        for line in lines {
            let name = HeaderName::from_bytes(header.as_bytes()).unwrap();
            headers.append(name, HeaderValue::from_str(line).unwrap());
        }
        proxies.client(peer.parse().unwrap(), &headers).to_string()
    }

    #[test]
    fn only_a_trusted_peer_is_believed() {
        let xff = "x-forwarded-for";
        assert_eq!(found(xff, "203.0.113.9", &["1.1.1.1"]), "203.0.113.9");
        assert_eq!(
            found(xff, "10.0.0.1", &["1.1.1.1, 198.51.100.7"]),
            "198.51.100.7"
        );
        assert_eq!(found(xff, "10.0.0.1", &["1.1.1.1", "10.0.0.2"]), "1.1.1.1");
        assert_eq!(
            found(xff, "10.0.0.1", &["1.1.1.1, junk, 10.0.0.2"]),
            "10.0.0.2"
        );
        assert_eq!(
            found(xff, "::ffff:10.0.0.1", &["[2001:db8::1]:443"]),
            "2001:db8::1"
        );
        assert_eq!(found(xff, "10.0.0.1", &[]), "10.0.0.1");
    }

    #[test]
    fn the_standard_header_is_read_the_same_way() {
        let lines = [
            "for=1.1.1.1, For=\"[2001:db8::1]:8\";proto=https",
            "for=10.0.0.3",
        ];
        assert_eq!(found("forwarded", "fd00::1", &lines), "2001:db8::1");
        assert_eq!(found("forwarded", "10.0.0.1", &["for=unknown"]), "10.0.0.1");
    }
}
