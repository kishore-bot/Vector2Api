//! The `traceparent` header of W3C Trace Context, read only from trusted callers.

use http::HeaderMap;

/// The position of the caller in its trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parent {
    pub trace_id: [u8; 16],
    pub span_id: [u8; 8],
    pub flags: u8,
}

impl Parent {
    /// The parent that the headers name. `None` for no header, two headers, or a
    /// value that the standard does not allow: then the request starts its own trace.
    #[must_use]
    pub fn read(headers: &HeaderMap) -> Option<Self> {
        let mut values = headers.get_all("traceparent").iter();
        match (values.next(), values.next()) {
            (Some(value), None) => Self::parse(value.as_bytes()),
            _ => None,
        }
    }

    /// The header value, version 00.
    #[must_use]
    pub fn to_text(&self) -> String {
        let hex = |bytes: &[u8]| bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        format!("00-{}-{}-{:02x}", hex(&self.trace_id), hex(&self.span_id), self.flags)
    }

    /// `version-trace-span-flags` in lower case hex. A newer version may add
    /// more after the flags; version 00 may not.
    #[must_use]
    pub fn parse(text: &[u8]) -> Option<Self> {
        if !(55..=512).contains(&text.len()) || text[2] != b'-' || text[35] != b'-' || text[52] != b'-' {
            return None;
        }
        let [version] = hex::<1>(&text[0..2])?;
        let longer = text.len() > 55;
        if version == 0xff || (longer && (version == 0 || text[55] != b'-')) {
            return None;
        }
        let trace_id = hex::<16>(&text[3..35])?;
        let span_id = hex::<8>(&text[36..52])?;
        let [flags] = hex::<1>(&text[53..55])?;
        (trace_id != [0; 16] && span_id != [0; 8]).then_some(Self { trace_id, span_id, flags })
    }
}

fn hex<const N: usize>(text: &[u8]) -> Option<[u8; N]> {
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let mut out = [0; N];
    for (to, pair) in out.iter_mut().zip(text.as_chunks::<2>().0) {
        *to = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    (text.len() == N * 2).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::Parent;

    const GOOD: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    #[test]
    fn reads_a_parent_and_refuses_wrong_ones() {
        let found = Parent::parse(GOOD.as_bytes()).expect("valid");
        assert_eq!((found.trace_id[0], found.span_id[1], found.flags), (0x4b, 0xf0, 1));
        assert!(Parent::parse(format!("cc{}-more", &GOOD[2..]).as_bytes()).is_some());
        for wrong in [
            "",
            &GOOD[..54],
            &format!("{GOOD}-more"),
            &format!("ff{}", &GOOD[2..]),
            &GOOD.to_uppercase(),
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
            "00-4bf92f3577b34da6a3ce929d0e0e473--00f067aa0ba902b7-01",
        ] {
            assert_eq!(Parent::parse(wrong.as_bytes()), None, "{wrong}");
        }
    }

    #[test]
    fn two_headers_give_no_parent() {
        let mut headers = http::HeaderMap::new();
        headers.append("traceparent", GOOD.parse().expect("header"));
        assert!(Parent::read(&headers).is_some());
        headers.append("traceparent", GOOD.parse().expect("header"));
        assert!(Parent::read(&headers).is_none());
    }
}
