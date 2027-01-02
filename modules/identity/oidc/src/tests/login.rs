//! `state`, `nonce`, the cookie, a second use and a mix-up of two providers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use v2_client::{Client, Options};
use v2_identity::{Algs, ClaimName, Identity, KeySet, KeyStore, Metadata, Policy, TenantRule, Verifier};
use zeroize::Zeroizing;

use crate::login::{
    Login, LoginState, Pending, Request, Secret, Session, TestSealer, Used, challenge, decode_query, encode,
    origin_of, Rate,
};

const NOW: u64 = 1_800_000_000;
const COOKIE_KEY: &[u8] = b"0123456789abcdef0123456789abcdef";

fn b64(bytes: impl AsRef<[u8]>) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn issuer(name: &str) -> String {
    format!("https://{name}.example")
}

fn login(name: &str, pair: &Ed25519KeyPair, iss_in_answer: bool) -> Login {
    let jwk = json!({"kty": "OKP", "crv": "Ed25519", "kid": name, "x": b64(pair.public_key().as_ref())});
    let keys = Arc::new(KeyStore::new(Duration::from_secs(900)));
    let metadata = Metadata {
        authorization_endpoint: Some(format!("{}/authorize", issuer(name))),
        token_endpoint: Some(format!("{}/token", issuer(name))),
        jwks_uri: format!("{}/keys", issuer(name)),
        iss_in_answer,
    };
    let set = KeySet::parse(json!({"keys": [jwk]}).to_string().as_bytes()).expect("set");
    keys.install(set, Some(metadata), Instant::now());
    let policy = Policy {
        issuer: issuer(name),
        audiences: Vec::new(),
        client_id: Some("web".into()),
        parties: Vec::new(),
        leeway: 0,
        tenant: TenantRule::Fixed("main".into()),
        user: ClaimName::flat("sub"),
        permissions: ClaimName::flat("permissions"),
        user_prefix: format!("{name}:"),
        require_email_verified: true,
    };
    Login {
        name: name.into(),
        client_id: "web".into(),
        redirect_uri: format!("https://app.example/auth/oidc/callback?provider={name}"),
        scopes: "openid".into(),
        secret: Secret::Basic(Zeroizing::new("secret".into())),
        client: Client::new(Options::default()).expect("client"),
        verifier: Verifier { policy, algorithms: Algs::ALL, keys },
    }
}

fn state() -> LoginState {
    let (a, b) = (Ed25519KeyPair::generate().expect("key"), Ed25519KeyPair::generate().expect("key"));
    let providers = vec![login("good", &a, true), login("other", &b, false)];
    LoginState::new(providers, COOKIE_KEY, "/".into(), 3600).expect("state")
}

fn pending(state: &str) -> Pending {
    Pending {
        provider: "good".into(),
        state: state.into(),
        nonce: Zeroizing::new("nonce".into()),
        verifier: Zeroizing::new("verifier".into()),
        return_to: "/home".into(),
        until: NOW + 600,
    }
}

fn request(cookie: Option<String>, query: &str) -> Request {
    let headers = cookie.map(|value| ("cookie:__Host-oidc".to_owned(), value));
    let query = decode_query(query);
    Request { readable: query.is_some(), query: query.unwrap_or_default(), headers: headers.into_iter().collect() }
}

fn good_query(state: &str) -> String {
    format!("provider=good&state={state}&code=abc&iss={}", encode(&issuer("good")))
}

#[test]
fn the_answer_needs_the_cookie_and_the_state_of_this_browser_once() {
    let login = state();
    let cookie = login.seal_pending(&pending("s1")).expect("sealed");
    assert!(login.accept(&request(None, &good_query("s1")), NOW).is_err());
    assert!(login.accept(&request(Some(cookie.clone()), &good_query("s2")), NOW).is_err());
    assert!(login.accept(&request(Some(format!("x{cookie}")), &good_query("s1")), NOW).is_err());
    assert!(login.accept(&request(Some(cookie.clone()), &good_query("s1")), NOW + 600).is_err(), "expired");
    let accepted = login.accept(&request(Some(cookie.clone()), &good_query("s1")), NOW).unwrap_or_else(|_| panic!("accepted"));
    assert_eq!(accepted.code.as_str(), "abc");
    assert_eq!(accepted.endpoint, format!("{}/token", issuer("good")));
    assert!(login.accept(&request(Some(cookie), &good_query("s1")), NOW).is_err(), "a second use");
}

#[test]
fn an_answer_of_another_provider_is_refused() {
    let login = state();
    let cookie = login.seal_pending(&pending("s1")).expect("sealed");
    let other = encode(&issuer("other"));
    let good = encode(&issuer("good"));
    for query in [
        format!("provider=good&state=s1&code=abc&iss={other}"),
        // The provider says that it sends iss, so it must be there.
        "provider=good&state=s1&code=abc".to_owned(),
        format!("provider=other&state=s1&code=abc&iss={good}"),
        format!("state=s1&code=abc&iss={good}"),
        format!("provider=good&state=s1&state=s1&code=abc&iss={good}"),
    ] {
        assert!(login.accept(&request(Some(cookie.clone()), &query), NOW).is_err(), "{query}");
    }
}

#[test]
fn a_login_without_a_name_in_its_address_takes_no_answer_of_another() {
    let (a, b) = (Ed25519KeyPair::generate().expect("key"), Ed25519KeyPair::generate().expect("key"));
    let mut plain = login("plain", &a, false);
    plain.redirect_uri = "https://app.example/auth/oidc/callback".into();
    let providers = vec![plain, login("good", &b, false)];
    let state = LoginState::new(providers, COOKIE_KEY, "/".into(), 3600).expect("state");
    let mut started = pending("s1");
    started.provider = "plain".into();
    let cookie = state.seal_pending(&started).expect("sealed");
    assert!(state.accept(&request(Some(cookie), "provider=good&state=s1&code=abc"), NOW).is_err());
}

#[test]
fn one_address_cannot_go_on_without_end() {
    let rate = Rate::default();
    let allowed = (0..100).filter(|_| rate.allow("2001:db8::1", NOW)).count();
    assert_eq!(allowed, 30);
    assert!(!rate.allow("2001:db8::ffff", NOW), "the same /64");
    assert!(rate.allow("192.0.2.1", NOW));
    assert!(rate.allow("2001:db8::1", NOW + 60), "a new minute");
}

#[test]
fn the_id_token_must_carry_the_nonce_and_be_of_the_provider() {
    let pair = Ed25519KeyPair::generate().expect("key");
    let good = login("good", &pair, true);
    let token = |claims: Value| {
        let header = b64(json!({"alg": "EdDSA", "kid": "good"}).to_string());
        let signed = format!("{header}.{}", b64(claims.to_string()));
        format!("{signed}.{}", b64(pair.sign(signed.as_bytes()).as_ref()))
    };
    let claims = json!({"iss": issuer("good"), "aud": "web", "sub": "u1", "nonce": "n1",
        "iat": NOW, "exp": NOW + 60});
    let found = LoginState::check_id_token(&good, &token(claims.clone()), "n1", NOW).expect("accepted");
    assert_eq!(found.user, "good:u1");
    assert!(LoginState::check_id_token(&good, &token(claims.clone()), "n2", NOW).is_err());
    for (name, value) in [("nonce", Value::Null), ("aud", json!("other")), ("iss", json!(issuer("other")))] {
        let mut changed = claims.clone();
        changed[name] = value;
        assert!(LoginState::check_id_token(&good, &token(changed), "n1", NOW).is_err(), "{name}");
    }
}

#[test]
fn a_session_cannot_be_changed_or_made_from_a_pending_login() {
    let login = state();
    let session = Session {
        tenant: "main".into(),
        user: "good:u1".into(),
        permissions: vec!["a".into()],
        until: NOW + 10,
        issuer: issuer("good"),
    };
    let sealed = login.seal_session(&session).expect("sealed");
    assert_eq!(login.session(sealed.as_bytes(), NOW).expect("open").user, "good:u1");
    assert!(login.session(sealed.as_bytes(), NOW + 10).is_none());
    let mut changed = sealed.clone().into_bytes();
    changed[20] = if changed[20] == b'A' { b'B' } else { b'A' };
    assert!(login.session(&changed, NOW).is_none());
    let pending = login.seal_pending(&pending("s")).expect("sealed");
    assert!(login.session(pending.as_bytes(), NOW).is_none());
    let gone = Session { issuer: issuer("removed"), ..session };
    let sealed = login.seal_session(&gone).expect("sealed");
    assert!(login.session(sealed.as_bytes(), NOW).is_none());
}

#[test]
fn a_session_value_has_the_prefix_and_no_token_in_the_cookie() {
    let login = state();
    let identity = Identity { tenant: "main".into(), user: "u".into(), permissions: Vec::new(), cap: None, expires: NOW, authenticated: None, key: None };
    let reply = login.finish(&issuer("good"), identity, "/home".into(), NOW, |_| {}).expect("reply");
    let text = format!("{reply:?}");
    assert!(text.contains("__Host-access=v2o1.") && text.contains("HttpOnly") && text.contains("/home"));
}

#[test]
fn another_key_opens_nothing() {
    let first = TestSealer::new(COOKIE_KEY, "p").expect("key");
    let second = TestSealer::new(b"another secret of thirty-two bytes!!", "p").expect("key");
    let purpose = TestSealer::new(COOKIE_KEY, "q").expect("key");
    let sealed = first.seal(b"x".to_vec()).expect("sealed");
    assert_eq!(first.open(sealed.as_bytes()).as_deref(), Some(&b"x"[..]));
    assert!(second.open(sealed.as_bytes()).is_none());
    assert!(purpose.open(sealed.as_bytes()).is_none());
}

#[test]
fn a_state_is_taken_once() {
    let used = Used::default();
    assert!(used.take("a", NOW + 1, NOW));
    assert!(!used.take("a", NOW + 1, NOW));
}

#[test]
fn pkce_of_rfc_7636_and_origins() {
    // RFC 7636, appendix B.
    assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    assert_eq!(origin_of("https://app.example:8443/auth/oidc/callback?a"), "https://app.example:8443");
}
