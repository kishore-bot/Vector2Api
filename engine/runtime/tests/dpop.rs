//! DPoP at the door of the app: routes, sessions and their later checks.

use std::sync::Arc;

use http::header::{AUTHORIZATION, COOKIE, ORIGIN};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use v2_dpop::{Claims, ClientKey, LocalReplay};
use v2_runtime::{App, Dpop, Head, Route, Service, SessionInput, SessionRule};
use v2_security::{Binding, CookieLogin, Identity, IdentityAuthenticator, Origins, Refusal};

const HERE: &str = "https://api.test";

/// The token `bound` is bound to the key, `free` is a bearer token.
struct Tokens(String);

impl IdentityAuthenticator for Tokens {
    fn verify(&self, token: &[u8]) -> Result<Arc<Identity>, Refusal> {
        let binding = match token {
            b"bound" => Binding::Key(self.0.as_str().into()),
            b"free" => Binding::Free,
            b"cookie" => Binding::CookieOnly,
            _ => return Err(Refusal::Unknown),
        };
        Ok(Arc::new(Identity::new("t".into(), "u".into(), Vec::new(), None).with_binding(binding)))
    }
}

struct Rig {
    app: App,
    key: ClientKey,
}

fn rig() -> Rig {
    let key = ClientKey::new().unwrap();
    let auth = Arc::new(Tokens(key.thumbprint()));
    let origins = Arc::new(Origins::new(&[HERE.to_owned()]));
    let cookie = Arc::new(CookieLogin { name: "__Host-access".into(), origins: origins.clone() });
    let route = |path: &str| {
        Route::new(Method::GET, path, |_, _| panic!("not run"))
            .identity_bearer(auth.clone())
            .cookie(cookie.clone())
    };
    let rule = SessionRule { input: SessionInput::Bytes, origins: origins.clone(), protocols: Vec::new() };
    let fresh = route("/fresh").fresh(300);
    let routes = vec![route("/closed"), route("/open").optional(), route("/live").session(rule), fresh];
    let dpop = Dpop::new(Some(vec![HERE.to_owned()]), None, Arc::new(LocalReplay::default()));
    Rig { app: App::new(routes).unwrap().with_dpop(Arc::new(dpop)), key }
}

impl Rig {
    fn proof(&self, path: &str, token: &str) -> String {
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        let claims = Claims {
            method: "GET",
            url: &format!("{HERE}{path}"),
            token: Some(token.as_bytes()),
            nonce: None,
            now: since.as_secs() as i64,
        };
        self.key.proof(&claims).unwrap()
    }

    fn with_proof(&self, path: &str) -> Vec<(http::HeaderName, String)> {
        vec![
            (AUTHORIZATION, "DPoP bound".into()),
            (http::HeaderName::from_static("dpop"), self.proof(path, "bound")),
        ]
    }
}

fn headers(pairs: &[(http::HeaderName, String)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        headers.append(name.clone(), HeaderValue::from_str(value).unwrap());
    }
    headers
}

fn head<'a>(path: &'a str, headers: &'a HeaderMap) -> Head<'a> {
    Head { method: &Method::GET, path, query: "", headers, peer: None }
}

#[test]
fn a_token_is_taken_only_the_way_it_is_bound() {
    let rig = rig();
    let admit = |path: &str, pairs: &[(http::HeaderName, String)]| {
        rig.app.admit(&head(path, &headers(pairs))).map(drop).map_err(|refusal| refusal.status)
    };
    let no = Err(StatusCode::UNAUTHORIZED);
    for path in ["/closed", "/open"] {
        assert_eq!(admit(path, &rig.with_proof(path)), Ok(()), "{path}");
        assert_eq!(admit(path, &[(AUTHORIZATION, "Bearer bound".into())]), no, "{path}");
        assert_eq!(admit(path, &[(AUTHORIZATION, "DPoP bound".into())]), no, "{path}");
        assert_eq!(admit(path, &[(COOKIE, "__Host-access=bound".into())]), no, "{path}");
        assert_eq!(admit(path, &[(AUTHORIZATION, "DPoP free".into())]), no, "{path}");
        assert_eq!(admit(path, &[(AUTHORIZATION, "Bearer free".into())]), Ok(()), "{path}");
        assert_eq!(admit(path, &[(AUTHORIZATION, "Bearer cookie".into())]), no, "{path}");
        assert_eq!(admit(path, &[(COOKIE, "__Host-access=cookie".into())]), Ok(()), "{path}");
    }
    // Two proofs are none, and a proof counts once.
    let mut twice = rig.with_proof("/closed");
    twice.push(twice[1].clone());
    assert_eq!(admit("/closed", &twice), no);
    let once = rig.with_proof("/closed");
    assert_eq!(admit("/closed", &once), Ok(()));
    assert_eq!(admit("/closed", &once), no);
}

#[test]
fn a_session_checks_the_proof_when_it_opens_and_not_at_each_later_check() {
    let rig = rig();
    let opening = headers(&rig.with_proof("/live"));
    let refused = |result: Result<(), v2_core::Response>| result.map_err(|refusal| refusal.status);
    assert_eq!(refused(rig.app.open_session(&head("/live", &opening)).map(drop)), Ok(()));
    // The same head again, as the session keeps it: the caller is checked, not the proof.
    for _ in 0..3 {
        assert_eq!(refused(rig.app.still_allowed(&head("/live", &opening), true)), Ok(()));
    }
    // A second session with the same proof is a replay.
    let no = Err(StatusCode::UNAUTHORIZED);
    assert_eq!(refused(rig.app.open_session(&head("/live", &opening)).map(drop)), no);
    // A page can give a token only as a protocol, which arrives as Bearer.
    let page = headers(&[(AUTHORIZATION, "Bearer bound".into()), (ORIGIN, HERE.into())]);
    assert_eq!(refused(rig.app.open_session(&head("/live", &page)).map(drop)), no);
    assert_eq!(refused(rig.app.still_allowed(&head("/live", &page), true)), no);
}

#[test]
fn a_401_says_why_and_names_the_algorithm() {
    let rig = rig();
    let challenge = |pairs: &[(http::HeaderName, String)]| {
        let refusal = rig.app.admit(&head("/closed", &headers(pairs))).map(drop).unwrap_err();
        let all: Vec<_> = refusal.headers.iter().filter(|(name, _)| name == "www-authenticate").collect();
        assert_eq!(all.len(), 1);
        all[0].1.to_str().unwrap().to_owned()
    };
    assert_eq!(challenge(&[]), "Bearer, DPoP algs=\"ES256\"");
    let bearer = challenge(&[(AUTHORIZATION, "Bearer bound".into())]);
    assert!(bearer.starts_with("DPoP error=\"invalid_token\"") && bearer.ends_with("algs=\"ES256\""), "{bearer}");
}

#[test]
fn the_401_of_an_old_login_names_the_scheme_of_the_token() {
    let rig = rig();
    let challenge = |pairs: &[(http::HeaderName, String)]| {
        let refusal = rig.app.admit(&head("/fresh", &headers(pairs))).map(drop).unwrap_err();
        let found = refusal.headers.iter().find(|(name, _)| name == "www-authenticate").unwrap();
        found.1.to_str().unwrap().to_owned()
    };
    let bound = challenge(&rig.with_proof("/fresh"));
    assert!(bound.starts_with("DPoP error=\"insufficient_user_authentication\""), "{bound}");
    assert!(bound.ends_with("max_age=\"300\", algs=\"ES256\""), "{bound}");
    let free = challenge(&[(AUTHORIZATION, "Bearer free".into())]);
    assert!(free.starts_with("Bearer error=\"insufficient_user_authentication\""), "{free}");
}
