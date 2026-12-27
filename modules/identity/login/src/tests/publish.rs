//! The public keys and the server metadata, and the `iss` of the tokens.

use serde_json::{Value, json};
use v2_sdk::Val;

use super::helpers::{Rig, rig, run};
use crate::rules::access::{ISSUER, new_key};
use crate::web::request::Request;

const ADDRESS: &str = "https://login.example.org";
const KEYS: &str = "/.well-known/jwks.json";
const ABOUT: &str = "/.well-known/oauth-authorization-server";

async fn get(rig: &Rig, path: &str) -> (u16, String, Value) {
    let request = Request {
        method: "GET",
        path,
        query: "",
        origin: Some("https://elsewhere.example"),
        two_origins: false,
        content_type: None,
        refresh_cookie: None,
        address: None,
        proven: None,
        asker: None,
        body: &[],
    };
    let answer = crate::web::answer(&rig.state, &request).await;
    let cache = answer.headers.iter().find(|(n, _)| *n == "cache-control").expect("cache").1.clone();
    let body = answer.body.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    (answer.status, cache, body)
}

fn claims(token: &str) -> Value {
    let part = token.split('.').nth(1).expect("claims");
    serde_json::from_slice(&crate::crypto::unb64(part).expect("base64")).expect("json")
}

#[test]
fn the_keys_are_public_cached_and_hold_no_private_part() {
    run(async {
        let old = new_key().expect("key");
        let now = new_key().expect("key");
        let rig = rig(&[
            ("key", Val::from(now.expose())),
            ("previous", Val::from(old.expose())),
            ("cookie", Val::Bool(true)),
        ]);
        let (status, cache, body) = get(&rig, KEYS).await;
        assert_eq!((status, cache.as_str()), (200, "public, max-age=300"));
        let keys = body["keys"].as_array().expect("keys");
        assert_eq!(keys.len(), 2);
        for key in keys {
            let mut names: Vec<&str> = key.as_object().expect("key").keys().map(String::as_str).collect();
            names.sort_unstable();
            assert_eq!(names, ["alg", "crv", "kid", "kty", "use", "x", "y"], "no d");
        }
        // The reader that `oidc` uses takes the set.
        let text = serde_json::to_vec(&body).expect("json");
        v2_identity::KeySet::parse(&text).expect("a key set");
        // One key twice is published once.
        let same = rig_with(now.expose(), now.expose());
        assert_eq!(get(&same, KEYS).await.2["keys"].as_array().expect("keys").len(), 1);
    });
}

fn rig_with(key: &str, previous: &str) -> Rig {
    rig(&[("key", Val::from(key)), ("previous", Val::from(previous))])
}

#[test]
fn the_metadata_needs_an_issuer_and_the_tokens_carry_it() {
    run(async {
        let plain = rig(&[]);
        plain.account("ann", &[]).await;
        assert_eq!(get(&plain, ABOUT).await.0, 404);
        assert_eq!(claims(plain.log_in("ann").await.access.expose())["iss"], ISSUER);

        let named = rig(&[("issuer", Val::from(ADDRESS))]);
        named.account("ann", &[]).await;
        let (status, cache, body) = get(&named, ABOUT).await;
        assert_eq!((status, cache.as_str()), (200, "public, max-age=300"));
        let expected = json!({
            "issuer": ADDRESS,
            "jwks_uri": format!("{ADDRESS}{KEYS}"),
            "response_types_supported": ["none"],
        });
        assert_eq!(body, expected);
        let token = named.log_in("ann").await.access;
        assert_eq!(claims(token.expose())["iss"], ADDRESS);
        assert!(crate::services::verify::judge(&named.state, token.expose(), std::time::Instant::now()).is_ok());
    });
}

#[test]
fn publish_false_serves_nothing() {
    run(async {
        let rig = rig(&[("publish", Val::Bool(false)), ("issuer", Val::from(ADDRESS))]);
        for path in [KEYS, ABOUT] {
            let (status, cache, _) = get(&rig, path).await;
            assert_eq!((status, cache.as_str()), (404, "no-store"), "{path}");
        }
    });
}

#[test]
fn an_issuer_that_is_not_a_plain_address_is_refused() {
    let parse = |issuer: &str, flavor: &str| {
        let pairs = [("flavor", flavor), ("issuer", issuer)].map(|(k, v)| (k.to_owned(), Val::from(v)));
        crate::settings::Config::from_pairs(pairs.into()).is_ok()
    };
    assert!(parse(ADDRESS, "release"));
    assert!(parse("http://127.0.0.1:8443", "dev"));
    assert!(!parse("http://127.0.0.1:8443", "release"), "plain http only in dev");
    assert!(!parse("http://login.example.org", "dev"), "plain http only to loopback");
    for bad in ["login.example.org", "https://a.example/", "https://a.example/x", "https://a.example?x=1",
        "https://user@a.example", "https://a.example#x"]
    {
        assert!(!parse(bad, "dev"), "{bad}");
    }
}
