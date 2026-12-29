//! Azure signatures. Shared Key signs each request (HMAC-SHA256 with the base64
//! decoded account key). A service SAS for one blob (version 2020-12-06) makes the
//! links. Pure functions: the time is a parameter.
//!
//! The field lists follow the Learn pages "Authorize with Shared Key" and "Create a
//! service SAS". The expected signatures in the tests were computed by a separate
//! Python script (hmac + base64) from the same field lists. No published Azure
//! signature value was used, so they are not checked against Microsoft.

use std::collections::BTreeMap;

use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use v2_storage::uri;

type HmacSha256 = Hmac<Sha256>;

/// The version sent with every request: the newest one fully deployed, per the Learn
/// page "Versioning for Azure Storage" (2026-04-06; 2026-10-06 is not yet everywhere).
pub const VERSION: &str = "2026-04-06";
/// The SAS version whose string-to-sign is built here.
pub const SAS_VERSION: &str = "2020-12-06";

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// The account name and the decoded account key.
pub struct Creds {
    pub account: String,
    pub key: Vec<u8>,
}

/// One request to sign. `ms` holds the `x-ms-*` headers (names in lowercase). `path`
/// is the encoded path from the container on. `query` holds values as they are, not encoded.
pub struct Req<'a> {
    pub verb: &'a str,
    pub length: usize,
    pub ms: &'a [(String, String)],
    pub path: &'a str,
    pub query: &'a [(String, String)],
}

/// The base64 key of an account or a SAS, decoded. `None` when it is not base64.
pub fn key_of(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(text.trim()).ok().filter(|key| !key.is_empty())
}

/// HMAC-SHA256 of `text`, base64. Any key length is accepted by HMAC, so the error
/// branch is only for the type; it gives an empty signature, which the server refuses.
fn mac_b64(key: &[u8], text: &str) -> String {
    let Ok(mut mac) = HmacSha256::new_from_slice(key) else {
        return String::new();
    };
    mac.update(text.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

/// The `Authorization` value of a Shared Key request.
pub fn shared_key(creds: &Creds, req: &Req) -> String {
    let length = if req.length == 0 { String::new() } else { req.length.to_string() };
    let mut ms: Vec<(String, String)> = req.ms.iter().map(|(n, v)| (n.to_ascii_lowercase(), v.trim().to_owned())).collect();
    ms.sort();
    let mut text = String::new();
    // The verb, then 11 standard fields: Content-Encoding, Content-Language, Content-Length,
    // Content-MD5, Content-Type, Date, If-Modified-Since, If-Match, If-None-Match,
    // If-Unmodified-Since and Range. Only Content-Length is used; Date stays empty
    // because `x-ms-date` is sent.
    for field in [req.verb, "", "", length.as_str(), "", "", "", "", "", "", "", ""] {
        text.push_str(field);
        text.push('\n');
    }
    for (name, value) in &ms {
        text.push_str(&format!("{name}:{value}\n"));
    }
    text.push_str(&canonical_resource(&creds.account, req.path, req.query));
    format!("SharedKey {}:{}", creds.account, mac_b64(&creds.key, &text))
}

/// The account, the encoded path, then the query sorted by lowercase name with
/// values joined by commas. Azure requires exactly this layout.
fn canonical_resource(account: &str, path: &str, query: &[(String, String)]) -> String {
    let mut by_name: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in query {
        by_name.entry(name.to_ascii_lowercase()).or_default().push(value.clone());
    }
    let mut out = format!("/{account}{path}");
    for (name, mut values) in by_name {
        values.sort();
        out.push_str(&format!("\n{name}:{}", values.join(",")));
    }
    out
}

/// The query of a read-only service SAS for one blob, valid until `expires` (ISO time,
/// as `iso` makes it). The blob name is signed as it is, not encoded.
pub fn blob_sas(creds: &Creds, container: &str, blob: &str, expires: &str) -> String {
    let resource = format!("/blob/{}/{container}/{blob}", creds.account);
    // The 16 fields of the string-to-sign for version 2020-12-06, in order: permissions,
    // start, expiry, resource, identifier, IP, protocol, version, resource type, snapshot
    // time, encryption scope, and the five response headers.
    let fields = ["r", "", expires, resource.as_str(), "", "", "", SAS_VERSION, "b", "", "", "", "", "", "", ""];
    let sig = mac_b64(&creds.key, &fields.join("\n"));
    format!("sv={SAS_VERSION}&se={}&sp=r&sr=b&sig={}", uri::encode(expires, false), uri::encode(&sig, false))
}

/// ISO time (`2015-08-30T12:36:00Z`) from a stamp of `time::stamps` (`20150830T123600Z`).
pub fn iso(stamp: &str) -> String {
    format!("{}-{}-{}T{}:{}:{}Z", &stamp[0..4], &stamp[4..6], &stamp[6..8], &stamp[9..11], &stamp[11..13], &stamp[13..15])
}

/// The RFC 1123 date of a stamp, as the `x-ms-date` header needs it.
pub fn rfc1123(stamp: &str) -> String {
    let num = |range: std::ops::Range<usize>| stamp.get(range).and_then(|t| t.parse::<i64>().ok()).unwrap_or(0);
    let (year, month, day) = (num(0..4), num(4..6), num(6..8));
    let (hour, minute, second) = (num(9..11), num(11..13), num(13..15));
    let weekday = DAYS[(days_from_civil(year, month, day) + 4).rem_euclid(7) as usize];
    let name = MONTHS[(month.clamp(1, 12) - 1) as usize];
    format!("{weekday}, {day:02} {name} {year} {hour:02}:{minute:02}:{second:02} GMT")
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds() -> Creds {
        Creds { account: "myaccount".to_owned(), key: b"testkey".to_vec() }
    }

    #[test]
    fn shared_key_get_matches_the_reference() {
        // Reference: Python hmac over the same field list (see the module comment).
        let ms = vec![("x-ms-date".to_owned(), "Fri, 26 Jun 2015 23:39:12 GMT".to_owned()), ("x-ms-version".to_owned(), VERSION.to_owned())];
        let query = vec![("restype".to_owned(), "container".to_owned()), ("comp".to_owned(), "metadata".to_owned())];
        let req = Req { verb: "GET", length: 0, ms: &ms, path: "/mycontainer", query: &query };
        assert_eq!(shared_key(&creds(), &req), "SharedKey myaccount:Am7fiSOHE9VQZXiDOiRKE6j5PnM05dSetD4DXp+y5LM=");
    }

    #[test]
    fn shared_key_put_block_matches_the_reference() {
        let ms = vec![
            ("x-ms-date".to_owned(), "Fri, 26 Jun 2015 23:39:12 GMT".to_owned()),
            ("x-ms-version".to_owned(), VERSION.to_owned()),
            ("x-ms-blob-type".to_owned(), "BlockBlob".to_owned()),
        ];
        let query = vec![("comp".to_owned(), "block".to_owned()), ("blockid".to_owned(), "MDAwMDAwMDE=".to_owned())];
        let req = Req { verb: "PUT", length: 8, ms: &ms, path: "/mycontainer/myblob", query: &query };
        assert_eq!(shared_key(&creds(), &req), "SharedKey myaccount:1Gma94tpzPRJRlxn6ag0pHv0zYyioqAfTjg6kIMBocQ=");
    }

    #[test]
    fn zero_length_is_an_empty_field() {
        let ms = vec![("x-ms-date".to_owned(), "d".to_owned())];
        let req = Req { verb: "PUT", length: 0, ms: &ms, path: "/c", query: &[] };
        let with_zero = shared_key(&creds(), &req);
        let req_eight = Req { length: 8, ..req };
        assert_ne!(with_zero, shared_key(&creds(), &req_eight));
    }

    #[test]
    fn blob_sas_matches_the_reference() {
        let sas = blob_sas(&creds(), "mycontainer", "myblob", "2026-01-01T00:00:00Z");
        assert_eq!(sas, "sv=2020-12-06&se=2026-01-01T00%3A00%3A00Z&sp=r&sr=b&sig=dpidV9C2QZa3khlDiw2uUfTSLugRv6gdFCkGbSYyDQA%3D");
    }

    #[test]
    fn iso_and_rfc1123_from_a_stamp() {
        assert_eq!(iso("20150830T123600Z"), "2015-08-30T12:36:00Z");
        // Friday 26 June 2015, the date of the Learn example for x-ms-date.
        assert_eq!(rfc1123("20150626T233912Z"), "Fri, 26 Jun 2015 23:39:12 GMT");
    }

    #[test]
    fn key_must_be_base64() {
        assert_eq!(key_of("dGVzdGtleQ=="), Some(b"testkey".to_vec()));
        assert_eq!(key_of("not base64!"), None);
    }
}
