//! `[login] dpop`: what is bound, and what is refused without the proof of the key.

use std::time::Instant;

use v2_sdk::{Reply, Val};

use super::helpers::{ORIGIN, PASSWORD, Rig, list, rig, run};
use crate::flows::session::{self, Tokens};
use crate::flows::sign_in;
use crate::secret::Secret;
use crate::services::verify::judge;
use crate::web::reply::Web;
use crate::web::request::Request;

/// Two thumbprints: of the owner and of somebody else.
const KEY: &str = "0ZcOCORZNYy-DWpqq30jZyJGHTN0d2HglBV3uiguA4I";
const OTHER: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

fn mode(word: &str) -> Rig {
    rig(&[("dpop", word.into()), ("cookie", true.into()), ("origins", list(&[ORIGIN]))])
}

async fn log_in(rig: &Rig, key: Option<&str>) -> Tokens {
    let password = Secret::new(PASSWORD.into());
    sign_in::log_in(&rig.state, "ann", &password, "", None, key).await.expect("in")
}

/// The seventh value that the engine gets for an access token; `None`: refused.
fn binding(rig: &Rig, tokens: &Tokens) -> Option<Val> {
    match judge(&rig.state, tokens.access.expose(), Instant::now()) {
        Ok(Reply::Value(Val::List(parts))) => parts.get(6).cloned(),
        _ => None,
    }
}

fn request<'a>(path: &'a str, body: &'a [u8]) -> Request<'a> {
    Request {
        method: "POST",
        path,
        query: "",
        origin: None,
        two_origins: false,
        content_type: Some("application/json"),
        refresh_cookie: None,
        address: None,
        proven: None,
        asker: None,
        body,
    }
}

async fn send(rig: &Rig, request: &Request<'_>) -> (Web, String) {
    let answer = crate::web::answer(&rig.state, request).await;
    let text = answer.body.as_ref().map(|body| String::from_utf8_lossy(body).into_owned());
    (answer, text.unwrap_or_default())
}

#[test]
fn a_token_of_a_login_with_a_key_is_bound_to_it() {
    run(async {
        let rig = mode("optional");
        rig.account("ann", &[]).await;
        let bound = log_in(&rig, Some(KEY)).await;
        assert_eq!(binding(&rig, &bound), Some(Val::from(KEY)));
        assert!(bound.bound);
        let plain = log_in(&rig, None).await;
        assert_eq!(binding(&rig, &plain), Some(Val::Null));
    });
}

#[test]
fn required_takes_unbound_tokens_as_cookies_only_and_off_takes_no_bound_one() {
    run(async {
        let required = mode("required");
        required.account("ann", &[]).await;
        let unbound = log_in(&required, None).await;
        assert_eq!(binding(&required, &unbound), Some(Val::Bool(true)));
        let off = mode("off");
        off.account("ann", &[]).await;
        let bound = log_in(&off, Some(KEY)).await;
        assert_eq!(binding(&off, &bound), None, "bound while it was on");
        // Nor its refresh token: `off` reads no proof.
        let body = format!("{{\"refresh_token\":\"{}\"}}", bound.refresh.expose()).into_bytes();
        let mut call = request("/auth/refresh", &body);
        call.proven = Some(KEY);
        assert_eq!(send(&off, &call).await.0.status, 400);
    });
}

#[test]
fn a_bound_refresh_token_is_of_no_use_without_the_key() {
    run(async {
        let rig = mode("optional");
        rig.account("ann", &[]).await;
        let first = log_in(&rig, Some(KEY)).await;
        let token = first.refresh.expose();
        for thief in [None, Some(OTHER)] {
            assert!(session::refresh(&rig.state, token, thief).await.is_err());
            assert!(session::log_out(&rig.state, token, thief).await.is_err());
        }
        // Nothing was used up and no session ended.
        let second = session::refresh(&rig.state, token, Some(KEY)).await.expect("the owner");
        assert_eq!(binding(&rig, &second), Some(Val::from(KEY)));
        assert!(session::refresh(&rig.state, token, Some(KEY)).await.is_err(), "used");
        assert!(session::refresh(&rig.state, second.refresh.expose(), Some(KEY)).await.is_err(), "ended");
    });
}

#[test]
fn a_thief_with_the_refresh_token_cannot_end_the_session_however_he_tries() {
    run(async {
        let rig = mode("optional");
        rig.account("ann", &[]).await;
        let token = log_in(&rig, Some(KEY)).await.refresh;
        // All that he can do with it: cut it, add to it, send his own proof or none.
        let (head, _) = token.expose().rsplit_once('.').expect("two parts");
        let cut = format!("{head}.x");
        let longer = format!("{}.{OTHER}", token.expose());
        for changed in [token.expose(), &cut, &longer] {
            for thief in [None, Some(OTHER)] {
                assert!(session::refresh(&rig.state, changed, thief).await.is_err(), "{changed}");
                // A logout of the real token is refused; nothing else ends the session.
                assert!(session::log_out(&rig.state, changed, thief).await.is_err(), "{changed}");
            }
        }
        session::refresh(&rig.state, token.expose(), Some(KEY)).await.expect("the session of the owner lives");
    });
}

#[test]
fn a_session_without_a_key_is_bound_by_the_first_refresh_with_one() {
    run(async {
        let rig = mode("optional");
        rig.account("ann", &[]).await;
        let plain = log_in(&rig, None).await;
        let bound = session::refresh(&rig.state, plain.refresh.expose(), Some(KEY)).await.expect("bound");
        assert_eq!(binding(&rig, &bound), Some(Val::from(KEY)));
        assert!(session::refresh(&rig.state, bound.refresh.expose(), None).await.is_err());
    });
}

#[test]
fn required_gives_tokens_in_a_body_only_to_a_key() {
    run(async {
        let rig = mode("required");
        rig.account("ann", &[]).await;
        let login = format!("{{\"username\":\"ann\",\"password\":\"{PASSWORD}\"}}").into_bytes();
        let mut call = request("/auth/login", &login);
        let (answer, text) = send(&rig, &call).await;
        assert_eq!(answer.status, 400, "{text}");
        assert!(text.contains("invalid_dpop_proof") && !text.contains("access_token"));
        // Refused before anything: no session was made.
        call.proven = Some(KEY);
        let (answer, text) = send(&rig, &call).await;
        assert_eq!(answer.status, 200);
        assert!(text.contains("\"token_type\":\"DPoP\""));

        // A browser with cookies stays as it was.
        let mut browser = request("/auth/login", &login);
        browser.origin = Some(ORIGIN);
        let (answer, text) = send(&rig, &browser).await;
        assert_eq!(answer.status, 200);
        assert!(!text.contains("token_type") && answer.headers.iter().any(|(name, _)| *name == "set-cookie"));
        // A browser that sends a proof gets bound tokens in the body and no cookie.
        browser.proven = Some(KEY);
        let (answer, text) = send(&rig, &browser).await;
        assert!(text.contains("access_token") && answer.headers.iter().all(|(name, _)| *name != "set-cookie"));

        // The refresh token of a cookie session is no key to tokens in a body.
        let unbound = log_in(&rig, None).await;
        let body = format!("{{\"refresh_token\":\"{}\"}}", unbound.refresh.expose()).into_bytes();
        let mut call = request("/auth/refresh", &body);
        assert_eq!(send(&rig, &call).await.0.status, 400);
        // Also not with the proof of somebody: it would make header tokens of a cookie.
        call.proven = Some(OTHER);
        assert_eq!(send(&rig, &call).await.0.status, 400);
        // The browser keeps its session.
        assert!(session::refresh(&rig.state, unbound.refresh.expose(), None).await.is_ok());
    });
}
