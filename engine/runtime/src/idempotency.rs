//! The `Idempotency-Key` header, and the digest that makes a key mean one request.
//!
//! A JSON body is hashed in a canonical form: no spaces, members sorted by
//! name, strings written the same way however they were escaped, and each
//! number kept exactly as written, so `1` and `1.0` differ and big integers
//! are never rounded. Members with the same name keep their order, because a
//! later one may win. A body that is not JSON, or is nested deeper than
//! `MAX_DEPTH`, is hashed as the bytes that were sent.

use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use serde::de::IgnoredAny;
use v2_schema::{Place, Problem};

use crate::request::Head;

/// The header of an idempotency key.
pub const IDEMPOTENCY_KEY: &str = "idempotency-key";
/// The most bytes of a key.
pub const MAX_KEY: usize = 255;

/// A request that the client may send again with the same key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keyed {
    /// 1 to 255 visible ASCII characters, or fewer when the route says so.
    pub key: Box<str>,
    /// Method, path and query string. Together with the body this is what
    /// must be the same when the key comes again.
    pub request: Box<str>,
}

/// The key of a head, when it has one of at most `most` bytes.
pub(crate) fn idempotency_key(head: &Head<'_>, most: usize) -> Result<Option<Keyed>, Problem> {
    let mut values = head.headers.get_all(IDEMPOTENCY_KEY).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let bytes = value.as_bytes();
    if values.next().is_some()
        || bytes.is_empty()
        || bytes.len() > most
        || !bytes.iter().all(u8::is_ascii_graphic)
    {
        return Err(Problem {
            place: Place::Header,
            field: IDEMPOTENCY_KEY.into(),
            message: format!("must be one value of 1 to {most} visible ASCII characters"),
        });
    }
    let key = std::str::from_utf8(bytes).expect("ASCII").into();
    let request = format!("{} {}?{}", head.method, head.path, head.query).into();
    Ok(Some(Keyed { key, request }))
}

/// Lists and objects inside each other. The walk calls itself for each level, so
/// this bounds its stack, whatever a client sends.
const MAX_DEPTH: usize = 64;

/// Hex SHA-256 digests of one request. `current` has the version prefix `v2:`.
/// `legacy` is the digest that keys stored before this rule have: the request
/// line and the raw body. Python checks both, so an old key still matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Digests {
    pub current: Box<str>,
    pub legacy: Box<str>,
}

/// `request` is the method, path and query. `body` is what was sent.
pub fn request_digests(request: &str, body: &[u8]) -> Digests {
    let legacy = hex(&sha256(&[request.as_bytes(), b"\n", body]));
    let current = match canonical_json(body) {
        Some(json) => hex(&sha256(&[request.as_bytes(), b"\njson\n", &json])),
        None => hex(&sha256(&[request.as_bytes(), b"\nraw\n", body])),
    };
    Digests {
        current: format!("v2:{current}").into(),
        legacy: legacy.into(),
    }
}

/// The name of the stored claim of a key: hex SHA-256 over the parts, each with
/// its length in front, so two lists of parts never give one text.
#[must_use]
pub fn claim_id(parts: &[&str]) -> String {
    let mut context = Context::new(&SHA256);
    for part in parts {
        context.update(&(part.len() as u64).to_be_bytes());
        context.update(part.as_bytes());
    }
    hex(context.finish().as_ref())
}

/// A random text that tells the run that claimed a key from every other one.
/// None: the system gives no random bytes.
#[must_use]
pub fn claim_token() -> Option<String> {
    let mut bytes = [0; 16];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(hex(&bytes))
}

fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut context = Context::new(&SHA256);
    for part in parts {
        context.update(part);
    }
    let mut out = [0; 32];
    out.copy_from_slice(context.finish().as_ref());
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The canonical form of a body that is valid JSON, or None.
fn canonical_json(body: &[u8]) -> Option<Vec<u8>> {
    // The walk only reads bytes that were checked here. `IgnoredAny` has no
    // nesting limit, so the walk has its own.
    serde_json::from_slice::<IgnoredAny>(body).ok()?;
    let mut walk = Walk {
        bytes: body,
        at: 0,
        depth: 0,
    };
    let mut out = Vec::with_capacity(body.len());
    walk.value(&mut out)?;
    Some(out)
}

struct Walk<'a> {
    bytes: &'a [u8],
    at: usize,
    depth: usize,
}

impl Walk<'_> {
    fn peek(&mut self) -> Option<u8> {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
        self.bytes.get(self.at).copied()
    }

    fn value(&mut self, out: &mut Vec<u8>) -> Option<()> {
        match self.peek()? {
            open @ (b'{' | b'[') => {
                if self.depth == MAX_DEPTH {
                    return None;
                }
                self.depth += 1;
                if open == b'{' {
                    self.object(out)?;
                } else {
                    self.array(out)?;
                }
                self.depth -= 1;
                Some(())
            }
            b'"' => {
                out.extend_from_slice(self.string()?.as_bytes());
                Some(())
            }
            _ => {
                // A number, `true`, `false` or `null`: kept as written.
                let start = self.at;
                while let Some(b) = self.bytes.get(self.at) {
                    if matches!(b, b',' | b']' | b'}' | b' ' | b'\t' | b'\n' | b'\r') {
                        break;
                    }
                    self.at += 1;
                }
                out.extend_from_slice(self.bytes.get(start..self.at)?);
                Some(())
            }
        }
    }

    fn array(&mut self, out: &mut Vec<u8>) -> Option<()> {
        self.at += 1;
        out.push(b'[');
        let mut first = true;
        loop {
            match self.peek()? {
                b']' => break,
                b',' => self.at += 1,
                _ => {
                    if !first {
                        out.push(b',');
                    }
                    first = false;
                    self.value(out)?;
                }
            }
        }
        self.at += 1;
        out.push(b']');
        Some(())
    }

    fn object(&mut self, out: &mut Vec<u8>) -> Option<()> {
        self.at += 1;
        let mut members: Vec<(String, Vec<u8>)> = Vec::new();
        loop {
            match self.peek()? {
                b'}' => break,
                b',' => self.at += 1,
                _ => {
                    let name = self.string()?;
                    if self.peek()? != b':' {
                        return None;
                    }
                    self.at += 1;
                    let mut value = Vec::new();
                    self.value(&mut value)?;
                    members.push((name, value));
                }
            }
        }
        self.at += 1;
        // A stable sort keeps members with the same name in the order sent.
        members.sort_by(|a, b| a.0.cmp(&b.0));
        out.push(b'{');
        for (index, (name, value)) in members.iter().enumerate() {
            if index > 0 {
                out.push(b',');
            }
            out.extend_from_slice(name.as_bytes());
            out.push(b':');
            out.extend_from_slice(value);
        }
        out.push(b'}');
        Some(())
    }

    /// A string, decoded and written back in one way: `\u0041` is `A`.
    fn string(&mut self) -> Option<String> {
        let start = self.at;
        self.at += 1;
        loop {
            match self.bytes.get(self.at)? {
                b'\\' => self.at += 2,
                b'"' => break,
                _ => self.at += 1,
            }
        }
        self.at += 1;
        let text: String = serde_json::from_slice(self.bytes.get(start..self.at)?).ok()?;
        serde_json::to_string(&text).ok()
    }
}

#[cfg(test)]
mod tests {
    use http::{HeaderMap, HeaderValue, Method};

    use super::{IDEMPOTENCY_KEY, hex, idempotency_key, request_digests, sha256};
    use crate::request::Head;

    const LINE: &str = "POST /orders?draft=1";

    fn current(body: &str) -> String {
        request_digests(LINE, body.as_bytes()).current.into()
    }

    #[test]
    fn a_key_is_no_longer_than_the_route_takes() {
        let taken = |length: usize, most: usize| {
            let mut headers = HeaderMap::new();
            headers.insert(IDEMPOTENCY_KEY, HeaderValue::from_str(&"k".repeat(length)).unwrap());
            let head = Head { method: &Method::POST, path: "/a", query: "", headers: &headers, peer: None };
            idempotency_key(&head, most).map(|found| found.is_some())
        };
        assert!(taken(200, 200).unwrap());
        assert!(taken(201, 200).unwrap_err().message.contains("1 to 200 "));
        assert!(taken(255, 255).unwrap());
    }

    #[test]
    fn a_claim_is_named_by_every_part_on_its_own() {
        let id = |parts: &[&str]| super::claim_id(parts);
        assert_eq!(id(&["acme", "u1"]), id(&["acme", "u1"]));
        assert_ne!(id(&["acme", "u1"]), id(&["acmeu", "1"]));
        assert_ne!(id(&["acme", "Bob"]), id(&["acme", "bob"]));
        assert_eq!(id(&[]).len(), 64);
        assert_ne!(super::claim_token(), super::claim_token());
    }

    #[test]
    fn spaces_and_member_order_do_not_change_the_digest() {
        assert_eq!(
            current(r#"{"a": 1, "b": [1, 2]}"#),
            current(r#"{"b":[1,2],"a":1}"#)
        );
        assert_eq!(current(r#"{"a":"\u0041"}"#), current(r#"{"a":"A"}"#));
    }

    #[test]
    fn numbers_are_kept_as_written_and_never_rounded() {
        assert_ne!(current(r#"{"n":1}"#), current(r#"{"n":1.0}"#));
        assert_ne!(
            current(r#"{"n":18446744073709551617}"#),
            current(r#"{"n":18446744073709551616}"#)
        );
        assert_ne!(
            current(r#"{"n":123456789012345678901234567890}"#),
            current(r#"{"n":123456789012345678901234567891}"#)
        );
    }

    #[test]
    fn duplicate_names_are_kept_in_their_order() {
        assert_ne!(current(r#"{"a":1,"a":2}"#), current(r#"{"a":2,"a":1}"#));
        assert_ne!(current(r#"{"a":1,"a":2}"#), current(r#"{"a":1}"#));
    }

    #[test]
    fn a_body_that_is_not_json_is_hashed_as_sent() {
        assert_ne!(current("{\"a\": 1 "), current("{\"a\":1"));
        assert_eq!(current("{\"a\": 1 "), current("{\"a\": 1 "));
        assert!(request_digests(LINE, b"").current.starts_with("v2:"));
    }

    #[test]
    fn deep_input_is_hashed_as_sent_and_does_not_overflow_the_stack() {
        for (open, close) in [("[", "]"), ("{\"a\":", "}")] {
            let nested = |depth: usize, space: &str| {
                format!("{}1{space}{}", open.repeat(depth), close.repeat(depth))
            };
            // Up to the limit spaces do not count. Past it the bytes do.
            assert_eq!(current(&nested(64, "")), current(&nested(64, " ")));
            assert_ne!(current(&nested(65, "")), current(&nested(65, " ")));
            assert!(current(&nested(400_000, "")).starts_with("v2:"));
        }
    }

    #[test]
    fn the_legacy_digest_is_the_old_formula() {
        let body = br#"{"a": 1}"#;
        let old = hex(&sha256(&[LINE.as_bytes(), b"\n", body]));
        assert_eq!(*request_digests(LINE, body).legacy, *old);
    }
}
