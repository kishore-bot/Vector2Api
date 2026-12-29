//! AWS Signature Version 4, written from the rules in the AWS documentation:
//! the canonical request, the string to sign, the derived key, and the header or
//! query form. Pure functions: the caller gives the time, so tests need no clock.
//!
//! Known answers: two tests hold values that AWS publishes (a signing key, and the
//! presigned GET of the S3 documentation). The header test compares with a value
//! made by an independent Python script (hmac + hashlib) from the same rules.

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use v2_storage::hex;
use v2_storage::uri;

type HmacSha256 = Hmac<Sha256>;

/// The credentials of one signature: an access key id and its secret.
pub struct Creds<'a> {
    pub access: &'a str,
    pub secret: &'a str,
}

/// The credential scope: the date, the region and the service.
pub struct Scope<'a> {
    pub date: &'a str,
    pub region: &'a str,
    pub service: &'a str,
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    // HMAC takes keys of any length, so `new_from_slice` cannot fail for these keys.
    match HmacSha256::new_from_slice(key) {
        Ok(mut mac) => {
            mac.update(data);
            mac.finalize().into_bytes().to_vec()
        }
        Err(_) => Vec::new(),
    }
}

/// SHA-256 of `data` in lower-case hex.
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(&Sha256::digest(data))
}

/// The signing key: four keyed hashes of the date, region, service and the word `aws4_request`.
pub fn signing_key(secret: &str, scope: &Scope<'_>) -> Vec<u8> {
    let date_key = hmac(format!("AWS4{secret}").as_bytes(), scope.date.as_bytes());
    let region_key = hmac(&date_key, scope.region.as_bytes());
    let service_key = hmac(&region_key, scope.service.as_bytes());
    hmac(&service_key, b"aws4_request")
}

/// The scope as the credential string uses it: `date/region/service/aws4_request`.
pub fn scope_text(scope: &Scope<'_>) -> String {
    format!("{}/{}/{}/aws4_request", scope.date, scope.region, scope.service)
}

/// One request to sign. `path` is already encoded; `query` holds the request's own
/// pairs (raw); `headers` are the signed ones; `payload` is the hash of the body.
pub struct Req<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a [(String, String)],
    pub headers: &'a [(String, String)],
    pub payload: &'a str,
}

/// The canonical request. `path` is already encoded; `query` is sorted here and
/// encoded here; `headers` are (lower-case name, trimmed value), sorted here.
pub fn canonical_request(method: &str, path: &str, query: &[(String, String)], headers: &[(String, String)], payload: &str) -> String {
    let mut pairs: Vec<(String, String)> = query
        .iter()
        .map(|(name, value)| (uri::encode(name, false), uri::encode(value, false)))
        .collect();
    pairs.sort();
    let canonical_query = pairs.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("&");
    let mut sorted: Vec<(String, String)> = headers.iter().map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned())).collect();
    sorted.sort();
    let mut canonical_headers = String::new();
    for (name, value) in &sorted {
        canonical_headers.push_str(&format!("{name}:{value}\n"));
    }
    let signed: Vec<&str> = sorted.iter().map(|(name, _)| name.as_str()).collect();
    format!("{method}\n{path}\n{canonical_query}\n{canonical_headers}\n{}\n{payload}", signed.join(";"))
}

/// The string to sign: the algorithm, the time, the scope and the hash of the canonical request.
pub fn string_to_sign(stamp: &str, scope: &Scope<'_>, canonical: &str) -> String {
    format!("AWS4-HMAC-SHA256\n{stamp}\n{}\n{}", scope_text(scope), sha256_hex(canonical.as_bytes()))
}

fn signature(key: &[u8], to_sign: &str) -> String {
    hex::encode(&hmac(key, to_sign.as_bytes()))
}

/// The `Authorization` header value for a request whose headers include `host`,
/// `x-amz-date` and `x-amz-content-sha256`.
pub fn authorization(creds: &Creds<'_>, scope: &Scope<'_>, stamp: &str, req: &Req<'_>) -> String {
    let headers = req.headers;
    let canonical = canonical_request(req.method, req.path, req.query, headers, req.payload);
    let to_sign = string_to_sign(stamp, scope, &canonical);
    let key = signing_key(creds.secret, scope);
    let mut names: Vec<String> = headers.iter().map(|(name, _)| name.to_ascii_lowercase()).collect();
    names.sort();
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}",
        creds.access,
        scope_text(scope),
        names.join(";"),
        signature(&key, &to_sign)
    )
}

/// The query string of a presigned URL, without the leading `?`. `extra` are the
/// request's own parameters (such as `uploadId`) that the signature must cover.
pub fn presigned_query(creds: &Creds<'_>, scope: &Scope<'_>, stamp: &str, req: &Req<'_>, expires: u64) -> String {
    let mut query: Vec<(String, String)> = req.query.to_vec();
    query.push(("X-Amz-Algorithm".into(), "AWS4-HMAC-SHA256".into()));
    query.push(("X-Amz-Credential".into(), format!("{}/{}", creds.access, scope_text(scope))));
    query.push(("X-Amz-Date".into(), stamp.to_owned()));
    query.push(("X-Amz-Expires".into(), expires.to_string()));
    query.push(("X-Amz-SignedHeaders".into(), "host".into()));
    let headers = req.headers.to_vec();
    let canonical = canonical_request(req.method, req.path, &query, &headers, "UNSIGNED-PAYLOAD");
    let to_sign = string_to_sign(stamp, scope, &canonical);
    let key = signing_key(creds.secret, scope);
    let sig = signature(&key, &to_sign);
    let mut pairs: Vec<String> = query.iter().map(|(name, value)| format!("{}={}", uri::encode(name, false), uri::encode(value, false))).collect();
    pairs.push(format!("X-Amz-Signature={sig}"));
    pairs.join("&")
}

#[cfg(test)]
mod tests {
    use super::*;

    // The secret of the AWS documentation's signing examples.
    const SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";

    fn scope() -> Scope<'static> {
        Scope { date: "20150830", region: "us-east-1", service: "s3" }
    }

    // A published AWS value: the signing key for 20150830, us-east-1, iam.
    #[test]
    fn signing_key_matches_the_published_value() {
        let iam = Scope { date: "20150830", region: "us-east-1", service: "iam" };
        assert_eq!(
            hex::encode(&signing_key(SECRET, &iam)),
            "c4afb1cc5771d871763a393e44b703571b55cc28424d1a5e86da6ed3c154a4b9"
        );
    }

    // A published AWS value: the presigned GET of the S3 documentation.
    #[test]
    fn presigned_get_matches_the_published_value() {
        let creds = Creds { access: "AKIAIOSFODNN7EXAMPLE", secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY" };
        let day = Scope { date: "20130524", region: "us-east-1", service: "s3" };
        let headers = vec![("host".to_owned(), "examplebucket.s3.amazonaws.com".to_owned())];
        let req = Req { method: "GET", path: "/test.txt", query: &[], headers: &headers, payload: "UNSIGNED-PAYLOAD" };
        let query = presigned_query(&creds, &day, "20130524T000000Z", &req, 86400);
        assert!(query.ends_with("&X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"));
    }

    #[test]
    fn header_authorization_matches_the_reference() {
        let creds = Creds { access: "AKIDEXAMPLE", secret: SECRET };
        let headers = vec![
            ("host".to_owned(), "examplebucket.s3.amazonaws.com".to_owned()),
            ("x-amz-content-sha256".to_owned(), sha256_hex(b"")),
            ("x-amz-date".to_owned(), "20150830T123600Z".to_owned()),
        ];
        let req = Req { method: "GET", path: "/test.txt", query: &[], headers: &headers, payload: &sha256_hex(b"") };
        let auth = authorization(&creds, &scope(), "20150830T123600Z", &req);
        assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature="));
        assert!(auth.ends_with("Signature=bbfdf4d3c3eab24da182f8f790e0c7d8e2a20658191717a6546076effa9f5a5e"));
    }

    #[test]
    fn canonical_query_is_sorted_and_encoded() {
        let query = vec![("prefix".to_owned(), "a b".to_owned()), ("max-keys".to_owned(), "2".to_owned())];
        let text = canonical_request("GET", "/", &query, &[("host".into(), "h".into())], "UNSIGNED-PAYLOAD");
        assert!(text.contains("\nmax-keys=2&prefix=a%20b\n"));
    }
}
