//! Which addresses a client may connect to when `refuse_private` is set. Checked
//! after name lookup, on the exact address that the connection then uses.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Whether this is a public unicast destination.
pub(crate) fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(mapped) => is_public_v4(mapped),
            None => is_public_v6(v6),
        },
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let shared = a == 100 && (64..128).contains(&b);
    let protocol = a == 192 && b == 0 && c == 0;
    let relay = a == 192 && b == 88 && c == 99;
    let benchmark = a == 198 && (b == 18 || b == 19);
    // 224/4 is multicast; 240/4 is reserved, including limited broadcast.
    !(a == 0
        || a >= 224
        || ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || shared
        || protocol
        || relay
        || benchmark)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    let [first, second, third, fourth, fifth, sixth, high, low] = segments;
    // The well-known NAT64 prefix carries an IPv4 destination in the last 32 bits.
    if [first, second, third, fourth, fifth, sixth] == [0x64, 0xff9b, 0, 0, 0, 0] {
        let [a, b] = high.to_be_bytes();
        let [c, d] = low.to_be_bytes();
        return is_public_v4(Ipv4Addr::new(a, b, c, d));
    }
    // Only global unicast space, excluding 6to4 and documentation.
    // This also excludes IPv4-compatible, site-local and local NAT64 addresses.
    if first & 0xe000 != 0x2000
        || first == 0x2002
        || (first == 0x2001 && second == 0x0db8)
        || (first == 0x3fff && second < 0x1000)
    {
        return false;
    }
    // Within 2001::/23, only the more specific globally reachable assignments count.
    if first == 0x2001 && second < 0x0200 {
        return matches!(
            segments,
            [0x2001, 1, 0, 0, 0, 0, 0, 1..=3]
                | [0x2001, 3, ..]
                | [0x2001, 4, 0x112, ..]
                | [0x2001, 0x20..=0x3f, ..]
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_non_public_destinations() {
        for text in [
            "0.0.0.1",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.0.2.1",
            "192.88.99.2",
            "192.168.0.1",
            "198.18.0.1",
            "224.0.0.1",
            "240.0.0.1",
            "::",
            "::1",
            "::8.8.8.8",
            "::ffff:127.0.0.1",
            "64:ff9b::169.254.169.254",
            "64:ff9b:1::808:808",
            "100::1",
            "100:0:0:1::1",
            "2001::1",
            "2001:2::1",
            "2001:db8::1",
            "2002:808:808::1",
            "3fff:fff::1",
            "5f00::1",
            "fc00::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
        ] {
            assert!(!is_public(text.parse().expect("IP address")), "{text}");
        }
    }

    #[test]
    fn accepts_public_destinations() {
        for text in ["8.8.8.8", "::ffff:8.8.8.8", "64:ff9b::8.8.8.8", "2001:4860::8888", "2001:1::3", "2606:4700::1111"] {
            assert!(is_public(text.parse().expect("IP address")), "{text}");
        }
    }
}
