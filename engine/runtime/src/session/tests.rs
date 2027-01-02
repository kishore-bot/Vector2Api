use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use bytes::Bytes;
use v2_schema::{Field, Type};
use v2_security::Origins;

use super::*;
use crate::{App, Head, Route, Service};

fn link(messages: usize, bytes: usize) -> (Arc<SessionLink>, Arc<AtomicUsize>) {
    let link = SessionLink::new(SessionLimits { send_messages: messages, send_bytes: bytes });
    let woken = Arc::new(AtomicUsize::new(0));
    let count = woken.clone();
    link.on_change(move || {
        count.fetch_add(1, Relaxed);
    });
    (link, woken)
}

fn text(value: &'static str) -> Frame {
    Frame::Text(Bytes::from_static(value.as_bytes()))
}

#[test]
fn the_buffer_is_limited_in_messages_and_bytes() {
    let (link, woken) = link(2, 10);
    assert_eq!(link.send(text("12345678901")), Sent::TooLarge);
    assert_eq!(link.send(text("123456")), Sent::Queued);
    assert_eq!(link.send(text("12345")), Sent::Full);
    assert_eq!(link.send(text("1234")), Sent::Queued);
    assert_eq!(link.send(text("")), Sent::Full);
    assert_eq!(woken.load(Relaxed), 0);
    assert_eq!(link.pop(), Some(text("123456")));
    assert_eq!(link.send(text("")), Sent::Queued);
}

#[test]
fn a_close_keeps_what_was_sent_and_an_end_drops_it() {
    let (link, _) = link(4, 100);
    assert_eq!(link.send(text("a")), Sent::Queued);
    link.close(4000);
    link.close(1000);
    assert_eq!(link.asked_code(), Some(4000));
    assert_eq!(link.send(text("b")), Sent::Closed);
    assert_eq!(link.pop(), Some(text("a")));
    link.end();
    assert!(matches!(link.receive(), Received::Closed));
}

#[test]
fn one_message_waits_and_a_waiting_app_is_woken() {
    let (link, woken) = link(4, 100);
    assert!(matches!(link.receive(), Received::Wait));
    link.deliver(Incoming::Bytes(Bytes::from_static(b"x")));
    assert_eq!(woken.load(Relaxed), 1);
    assert!(!link.wants_input());
    assert!(matches!(link.receive(), Received::Message(_)));
    assert!(link.wants_input());
}

#[test]
fn the_reason_of_a_wrong_message_names_the_field() {
    let rule = SessionRule {
        input: SessionInput::Json(Type::Object(vec![size()])),
        origins: Arc::new(Origins::new(&[])),
        protocols: Vec::new(),
    };
    let reason = rule.read(Bytes::from_static(br#"{"size":"big"}"#), true).unwrap_err();
    assert!(reason.starts_with("size: ") && reason.len() <= 123, "{reason}");
    assert!(rule.read(Bytes::from_static(b"{}"), false).is_err());
    assert!(rule.read(Bytes::from_static(br#"{"size":1}"#), true).is_ok());
}

fn size() -> Field {
    Field { name: "size".into(), ty: Type::INT, required: true, default: None }
}

#[test]
fn a_cookie_opens_a_session_only_with_an_allowed_origin() {
    use http::header::{AUTHORIZATION, COOKIE, HOST, ORIGIN};
    use http::{HeaderMap, HeaderValue, Method, StatusCode};
    use v2_security::{CookieLogin, Identity, IdentityAuthenticator, Refusal};

    struct One;
    impl IdentityAuthenticator for One {
        fn verify(&self, token: &[u8]) -> Result<Arc<Identity>, Refusal> {
            (token == b"t")
                .then(|| Arc::new(Identity::new("t".into(), "u".into(), Vec::new(), None)))
                .ok_or(Refusal::Unknown)
        }
    }

    let origins = Arc::new(Origins::new(&["https://a.example".to_owned()]));
    let cookie = CookieLogin { name: "__Host-s".into(), origins: origins.clone() };
    let rule = SessionRule { input: SessionInput::Bytes, origins, protocols: Vec::new() };
    let route = Route::new(Method::GET, "/live", |_, _| panic!("not run"))
        .identity_bearer(Arc::new(One))
        .cookie(Arc::new(cookie))
        .session(rule);
    let app = App::new(vec![route]).unwrap();
    let open = |pairs: &[(http::HeaderName, &'static str)]| {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_static("own.example"));
        for (name, value) in pairs {
            headers.insert(name.clone(), HeaderValue::from_static(value));
        }
        let head = Head { method: &Method::GET, path: "/live", query: "", headers: &headers, peer: None };
        app.open_session(&head).map(drop).map_err(|refusal| refusal.status)
    };
    let cookie = (COOKIE, "__Host-s=t");
    assert_eq!(open(std::slice::from_ref(&cookie)), Err(StatusCode::FORBIDDEN));
    assert_eq!(open(&[cookie.clone(), (ORIGIN, "https://b.example")]), Err(StatusCode::FORBIDDEN));
    assert_eq!(open(&[cookie.clone(), (ORIGIN, "https://a.example")]), Ok(()));
    assert_eq!(open(&[cookie, (ORIGIN, "https://own.example")]), Ok(()));
    // Without a cookie, a client that is no browser sends no Origin.
    assert_eq!(open(&[(AUTHORIZATION, "Bearer t")]), Ok(()));
    assert_eq!(
        open(&[(AUTHORIZATION, "Bearer t"), (ORIGIN, "https://b.example")]),
        Err(StatusCode::FORBIDDEN)
    );
}

#[test]
fn a_token_that_ends_also_ends_a_public_session() {
    use std::sync::atomic::AtomicBool;

    use http::header::AUTHORIZATION;
    use http::{HeaderMap, HeaderValue, Method, StatusCode};
    use v2_security::{Identity, IdentityAuthenticator, Refusal};

    struct Ends(AtomicBool);
    impl IdentityAuthenticator for Ends {
        fn verify(&self, _: &[u8]) -> Result<Arc<Identity>, Refusal> {
            (!self.0.load(Relaxed))
                .then(|| Arc::new(Identity::new("t".into(), "u".into(), Vec::new(), None)))
                .ok_or(Refusal::Unknown)
        }
    }

    let auth = Arc::new(Ends(AtomicBool::new(false)));
    let rule = SessionRule { input: SessionInput::Bytes, origins: Arc::new(Origins::new(&[])), protocols: Vec::new() };
    let route = Route::new(Method::GET, "/live", |_, _| panic!("not run"))
        .identity_bearer(auth.clone())
        .optional()
        .session(rule);
    let app = App::new(vec![route]).unwrap();
    let nobody = HeaderMap::new();
    let head = |headers| Head { method: &Method::GET, path: "/live", query: "", headers, peer: None };
    // Opened without a caller: nothing can end.
    assert!(app.still_allowed(&head(&nobody), false).is_ok());
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer t"));
    assert!(app.still_allowed(&head(&headers), true).is_ok());
    auth.0.store(true, Relaxed);
    let refused = app.still_allowed(&head(&headers), true).map_err(|refusal| refusal.status);
    assert_eq!(refused, Err(StatusCode::UNAUTHORIZED));
}

#[test]
fn a_module_takes_text_or_bytes_as_they_are() {
    let origins = Arc::new(Origins::new(&[]));
    let input = SessionInput::Raw { text: true, binary: false };
    let rule = SessionRule { input, origins, protocols: Vec::new() };
    assert!(matches!(rule.read(Bytes::from_static(b"{"), true), Ok(Incoming::Text(_))));
    assert!(rule.read(Bytes::from_static(b"x"), false).is_err());
}

#[test]
fn the_first_offered_protocol_that_is_known_is_chosen() {
    let known = ["b".to_owned(), "c".to_owned()];
    let mut headers = http::HeaderMap::new();
    assert_eq!(super::choose_protocol(&[], &headers), Ok(None));
    assert_eq!(super::choose_protocol(&known, &headers), Err(super::NoProtocol));
    headers.insert("sec-websocket-protocol", http::HeaderValue::from_static("a, c, b"));
    assert_eq!(super::choose_protocol(&known, &headers), Ok(Some("c")));
}

#[test]
fn what_was_sent_stays_for_the_network_after_a_close() {
    let link = SessionLink::new(SessionLimits { send_messages: 4, send_bytes: 16 });
    link.send(Frame::Text(Bytes::from_static(b"last")));
    link.close(1000);
    assert_eq!(link.pop(), Some(Frame::Text(Bytes::from_static(b"last"))));
}

/// `@on_error(Invalid)` words what the engine refuses, but a session is refused
/// by the engine itself: its handler must never start without its values.
#[test]
fn a_refused_upgrade_is_not_opened() {
    use http::{HeaderMap, Method, StatusCode};
    use v2_router::Param;

    let rule = SessionRule {
        input: SessionInput::Bytes,
        origins: Arc::new(Origins::new(&[])),
        protocols: Vec::new(),
    };
    let route = Route::new(Method::GET, "/live/{id}", |_, _| panic!("not run"))
        .path_params(vec![Param::int("id", 1, 9)])
        .session(rule)
        .on_refused(Arc::new(|_, _, _| panic!("not asked")));
    let app = App::new(vec![route]).unwrap();
    let headers = HeaderMap::new();
    let open = |path: &str| {
        let head = Head { method: &Method::GET, path, query: "", headers: &headers, peer: None };
        app.open_session(&head).map(drop).map_err(|refusal| refusal.status)
    };
    assert_eq!(open("/live/abc"), Err(StatusCode::UNPROCESSABLE_ENTITY));
    assert_eq!(open("/live/3"), Ok(()));
}

/// Time alone takes nothing away from an answer that has begun; the end of an access does.
#[test]
fn what_ends_an_answer_that_is_still_sent() {
    use http::header::AUTHORIZATION;
    use http::{HeaderMap, HeaderValue, Method};
    use v2_security::{Identity, IdentityAuthenticator, Refusal};

    use crate::service::Still;

    struct Says;
    impl IdentityAuthenticator for Says {
        fn verify(&self, token: &[u8]) -> Result<Arc<Identity>, Refusal> {
            let who = |permission: &str| Identity::new("t".into(), "u".into(), vec![permission.into()], None);
            match token {
                b"old-login" => Ok(Arc::new(who("read").with_authenticated(Some(1)))),
                b"less" => Ok(Arc::new(who("write"))),
                b"ran-out" => Err(Refusal::RanOut),
                b"unsure" => Err(Refusal::Unavailable),
                _ => Err(Refusal::Unknown),
            }
        }
    }

    let route = |path: &str| Route::new(Method::GET, path, |_, _| panic!("not run")).identity_bearer(Arc::new(Says));
    let routes = vec![route("/mine").allow("read").fresh(300), route("/all").optional()];
    let app = App::new(routes).unwrap();
    let still = |path, token: &str| {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, HeaderValue::from_str(&format!("Bearer {token}")).unwrap());
        app.still_served(&Head { method: &Method::GET, path, query: "", headers: &headers, peer: None })
    };
    assert_eq!(still("/mine", "old-login"), Still::Allowed);
    assert_eq!(still("/mine", "less"), Still::Ended);
    for path in ["/mine", "/all"] {
        assert_eq!(still(path, "ran-out"), Still::RanOut, "{path}");
        assert_eq!(still(path, "unsure"), Still::Unjudged, "{path}");
        assert_eq!(still(path, "logged-out"), Still::Ended, "{path}");
    }
    assert_eq!(still("/all", "less"), Still::Allowed);
}
