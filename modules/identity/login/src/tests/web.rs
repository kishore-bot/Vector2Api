//! The web layer: origins, cookies, bodies and routes that are off.

use v2_sdk::Val;

use super::helpers::{ORIGIN, PASSWORD, Rig, list, rig, run};
use crate::web::reply::Web;
use crate::web::request::{Asker, Request};

fn request<'a>(method: &'a str, path: &'a str, body: &'a [u8]) -> Request<'a> {
    Request {
        method,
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

async fn send(rig: &Rig, request: &Request<'_>) -> Web {
    crate::web::answer(&rig.state, request).await
}

fn cookies() -> Rig {
    rig(&[("cookie", Val::Bool(true)), ("origins", list(&[ORIGIN]))])
}

fn login() -> Vec<u8> {
    format!("{{\"username\":\"ann\",\"password\":\"{PASSWORD}\"}}").into_bytes()
}

#[test]
fn a_route_that_is_off_is_not_there() {
    run(async {
        let rig = rig(&[("sign_up", false.into()), ("api_keys", false.into()), ("totp", false.into())]);
        for (method, path) in [("POST", "/auth/sign-up"), ("GET", "/auth/keys"), ("POST", "/auth/totp")] {
            assert_eq!(send(&rig, &request(method, path, b"{}")).await.status, 404, "{path}");
        }
    });
}

#[test]
fn cookies_need_the_origin_and_hide_the_tokens() {
    run(async {
        let rig = cookies();
        rig.account("ann", &[]).await;
        let body = login();
        let mut call = request("POST", "/auth/login", &body);
        call.origin = Some("https://evil.example");
        assert_eq!(send(&rig, &call).await.status, 403, "another origin");
        call.origin = Some(ORIGIN);
        let answer = send(&rig, &call).await;
        assert_eq!(answer.status, 200);
        let set: Vec<&String> = answer.headers.iter().filter(|(n, _)| *n == "set-cookie").map(|(_, v)| v).collect();
        assert_eq!(set.len(), 2);
        assert!(set.iter().all(|c| c.starts_with("__Host-") && c.contains("HttpOnly; Secure; SameSite=")));
        let text = String::from_utf8(answer.body.expect("body")).expect("text");
        assert!(!text.contains("access_token") && !text.contains("refresh_token"));
    });
}

#[test]
fn the_refresh_cookie_needs_an_origin_and_the_body_routes_need_none() {
    run(async {
        let rig = cookies();
        rig.account("ann", &[]).await;
        let token = rig.log_in("ann").await.refresh;
        let mut call = request("POST", "/auth/web/refresh", b"");
        call.refresh_cookie = Some(token.clone());
        assert_eq!(send(&rig, &call).await.status, 403, "no origin");
        call.origin = Some("https://evil.example");
        assert_eq!(send(&rig, &call).await.status, 403, "another origin");
        call.origin = Some(ORIGIN);
        assert_eq!(send(&rig, &call).await.status, 200);
        let body = format!("{{\"refresh_token\":\"{}\"}}", rig.log_in("ann").await.refresh.expose()).into_bytes();
        let answer = send(&rig, &request("POST", "/auth/refresh", &body)).await;
        assert_eq!(answer.status, 200);
        assert!(answer.headers.iter().all(|(name, _)| *name != "set-cookie"));
    });
}

#[test]
fn a_caller_is_needed() {
    run(async {
        let rig = cookies();
        assert_eq!(send(&rig, &request("GET", "/auth/me", b"")).await.status, 401);
    });
}

#[test]
fn a_bearer_caller_without_the_limit_word_cannot_change_the_account() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let mut call = request("POST", "/auth/logout-all", b"");
        call.asker = Some(Asker { tenant: "acme", user: &ann.id, permissions: Vec::new(), limited: true });
        assert_eq!(send(&rig, &call).await.status, 403);
        call.asker = Some(Asker { tenant: "acme", user: &ann.id, permissions: Vec::new(), limited: false });
        assert_eq!(send(&rig, &call).await.status, 204);
    });
}

#[test]
fn a_body_that_is_not_json_or_not_known_is_refused_without_repeating_it() {
    run(async {
        let rig = rig(&[]);
        let mut call = request("POST", "/auth/login", b"{\"username\":\"a\",\"password\":\"hunter2hunter2\",\"x\":1}");
        let answer = send(&rig, &call).await;
        assert_eq!(answer.status, 422, "read, and it has a field that is not known");
        assert!(!String::from_utf8(answer.body.expect("body")).expect("text").contains("hunter2"));
        call.body = b"{\"username\":";
        assert_eq!(send(&rig, &call).await.status, 400, "not JSON");
        call.content_type = Some("application/x-www-form-urlencoded");
        assert_eq!(send(&rig, &call).await.status, 400);
    });
}

#[test]
fn an_app_without_a_browser_gets_its_tokens_in_the_body() {
    run(async {
        let rig = cookies();
        rig.account("ann", &[]).await;
        let body = login();
        let answer = send(&rig, &request("POST", "/auth/login", &body)).await;
        assert_eq!(answer.status, 200);
        assert!(answer.headers.iter().all(|(name, _)| *name != "set-cookie"));
        assert!(String::from_utf8(answer.body.expect("body")).expect("text").contains("refresh_token"));
    });
}
