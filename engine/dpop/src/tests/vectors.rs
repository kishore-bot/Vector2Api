//! The examples of RFC 9449 (figures 2, 9, 13 and 14).

use crate::{Address, Expect, Fault, check, normal_url, token_hash};

/// Figure 2: a proof for a token request.
const TOKEN_PROOF: &str = concat!(
    "eyJ0eXAiOiJkcG9wK2p3dCIsImFsZyI6IkVTMjU2IiwiandrIjp7Imt0eSI6IkVDIiwieCI6Imw4dEZyaHgtMzR0VjNo",
    "UklDUkRZOXpDa0RscEJoRjQyVVFVZldWQVdCRnMiLCJ5IjoiOVZFNGpmX09rX282NHpiVFRsY3VOSmFqSG10NnY5VERW",
    "clUwQ2R2R1JEQSIsImNydiI6IlAtMjU2In19.eyJqdGkiOiItQndDM0VTYzZhY2MybFRjIiwiaHRtIjoiUE9TVCIsImh0",
    "dSI6Imh0dHBzOi8vc2VydmVyLmV4YW1wbGUuY29tL3Rva2VuIiwiaWF0IjoxNTYyMjYyNjE2fQ.2-GxA6T8lP4vfrg8v",
    "-FdWP0A0zdrj8igiMLvqRMUvwnQg4PtFLbdLXiOSsX0x7NVY-FNyJK70nfbV37xRZT3Lg",
);
/// Figure 13: a proof with an access token.
const RESOURCE_PROOF: &str = concat!(
    "eyJ0eXAiOiJkcG9wK2p3dCIsImFsZyI6IkVTMjU2IiwiandrIjp7Imt0eSI6IkVDIiwieCI6Imw4dEZyaHgtMzR0VjNo",
    "UklDUkRZOXpDa0RscEJoRjQyVVFVZldWQVdCRnMiLCJ5IjoiOVZFNGpmX09rX282NHpiVFRsY3VOSmFqSG10NnY5VERW",
    "clUwQ2R2R1JEQSIsImNydiI6IlAtMjU2In19.eyJqdGkiOiJlMWozVl9iS2ljOC1MQUVCIiwiaHRtIjoiR0VUIiwiaHR1",
    "IjoiaHR0cHM6Ly9yZXNvdXJjZS5leGFtcGxlLm9yZy9wcm90ZWN0ZWRyZXNvdXJjZSIsImlhdCI6MTU2MjI2MjYxOCwi",
    "YXRoIjoiZlVIeU8ycjJaM0RaNTNFc05yV0JiMHhXWG9hTnk1OUlpS0NBcWtzbVFFbyJ9.2oW9RP35yRqzhrtNP86L-Ey",
    "71EOptxRimPPToA1plemAgR6pxHF8y6-yqyVnmcw6Fy1dqd-jfxSYoMxhAJpLjA",
);
const ACCESS_TOKEN: &[u8] = b"Kz~8mXK1EalYznwH-LC-1fBAo.4Ljp~zsPE_NeO.gxU";
const JKT: &str = "0ZcOCORZNYy-DWpqq30jZyJGHTN0d2HglBV3uiguA4I";

#[test]
fn the_token_request_of_the_rfc_passes() {
    let origins = ["https://server.example.com".to_owned()];
    let expect = Expect {
        method: "POST",
        address: Address::Public(&origins),
        path: "/token",
        token: None,
        bound: None,
        now: 1_562_262_616,
        nonce: None,
    };
    let accepted = check(TOKEN_PROOF.as_bytes(), &expect).unwrap();
    // Figure 9: the thumbprint of the same key.
    assert_eq!(accepted.jkt, JKT);
}

#[test]
fn the_protected_request_of_the_rfc_passes() {
    let origins = ["https://resource.example.org".to_owned()];
    let expect = |token| Expect {
        method: "GET",
        address: Address::Public(&origins),
        path: "/protectedresource",
        token: Some(token),
        bound: Some(JKT),
        now: 1_562_262_620,
        nonce: None,
    };
    check(RESOURCE_PROOF.as_bytes(), &expect(ACCESS_TOKEN)).unwrap();
    assert_eq!(token_hash(ACCESS_TOKEN), "fUHyO2r2Z3DZ53EsNrWBb0xWXoaNy59IiKCAqksmQEo");
    let other = check(RESOURCE_PROOF.as_bytes(), &expect(b"another.token")).unwrap_err();
    assert_eq!(other, Fault::TokenHash);
}

#[test]
fn addresses_compare_in_normal_form() {
    let same = |a: &str, b: &str| assert_eq!(normal_url(a).unwrap(), normal_url(b).unwrap(), "{a} {b}");
    same("HTTPS://API.Example.com:443/a", "https://api.example.com/a?x=1#y");
    same("http://example.com:80", "http://example.com/");
    same("https://a.example:/b", "https://a.example/b");
    same("https://a.example/%7euser/%2f", "https://a.example/~user/%2F");
    same("https://a.example/a/./b/../c", "https://a.example/a/c");
    same("https://a.example/a/b/..", "https://a.example/a/");
    same("https://[::1]:443/x", "https://[::1]/x");
    let differs = |a: &str, b: &str| assert_ne!(normal_url(a).unwrap(), normal_url(b).unwrap(), "{a} {b}");
    differs("https://a.example/a%2Fb", "https://a.example/a/b");
    differs("https://a.example/A", "https://a.example/a");
    differs("https://a.example/a/", "https://a.example/a");
    differs("https://a.example:8443/", "https://a.example/");
    differs("http://a.example/", "https://a.example/");
    for bad in [
        "a.example/x",
        "wss://a.example/x",
        "https://user@a.example/x",
        "https://a.example:x/",
        "https:///x",
        "https://a.example/%zz",
        "https://a.example/%4",
        "https://a.example/ x",
    ] {
        assert!(normal_url(bad).is_none(), "{bad}");
    }
}
