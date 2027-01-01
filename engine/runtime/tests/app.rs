use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use http::header::{ACCEPT, ALLOW, AUTHORIZATION, WWW_AUTHENTICATE};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use v2_core::Response;
use v2_router::{Param, QuerySchema};
use v2_runtime::native::{ListQuery, MemoryTable};
use v2_runtime::{App, BuildError, Call, Head, InnerParts, Reply, Route, Service};
use v2_schema::{Value, json};
use v2_security::{AdaptiveLimit, Authenticator, Caller, Identity, IdentityAuthenticator, Refusal, StaticTokens};
use v2_security::{RateCheck, RateRefusal, RateStore, RouteRate};

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

fn orders() -> App {
    let rows = |name: &str| {
        vec![
            vec![Value::Int(2), text(&format!("{name} Two"))],
            vec![Value::Int(1), text(&format!("{name} One"))],
        ]
    };
    let table = MemoryTable::new(&["id", "customer_name"], vec![rows("Blue"), rows("Green")]);
    let tokens = StaticTokens::new(&[
        ("demo-blue", Caller { id: 0, tenant: 0 }),
        ("demo-green", Caller { id: 1, tenant: 1 }),
        ("demo-empty", Caller { id: 9, tenant: 9 }),
    ]);
    App::new(vec![
        Route::list("/v1/orders", ListQuery::new(Arc::new(table), 0))
            .bearer(Arc::new(tokens))
            .query(QuerySchema::new(vec![
                Param::int("limit", 1, 2).or(Value::Int(2)),
            ])),
    ])
    .unwrap()
}

fn send(app: &App, method: Method, path: &str, query: &str, auth: &[&str]) -> Response {
    let mut headers = HeaderMap::new();
    for value in auth {
        headers.append(AUTHORIZATION, HeaderValue::from_str(value).unwrap());
    }
    let head = Head {
        method: &method,
        path,
        query,
        headers: &headers,
        peer: None,
    };
    match app.admit(&head) {
        Err(refusal) => refusal,
        Ok(call) => match app.run(call, Bytes::new()) {
            Reply::Now(response) => response,
            Reply::Later(_) => panic!("native lane must answer at once"),
        },
    }
}

fn header(response: &Response, wanted: HeaderName) -> &HeaderValue {
    let mut found = response.headers.iter().filter(|(name, _)| *name == wanted);
    let (_, value) = found.next().expect("the header is sent");
    assert!(found.next().is_none(), "the header is sent once");
    value
}

fn get(app: &App, query: &str, auth: &[&str]) -> Response {
    send(app, Method::GET, "/v1/orders", query, auth)
}

#[test]
fn only_streaming_routes_negotiate_events() {
    let app = App::new(
        [("/unary", false), ("/stream", true)]
            .into_iter()
            .map(|(path, streams)| {
                Route::new(Method::GET, path, |_, _| unreachable!()).streams(streams)
            })
            .collect(),
    )
    .unwrap();
    let mut headers = HeaderMap::new();
    headers.append(ACCEPT, HeaderValue::from_static("*/*"));
    headers.append(
        ACCEPT,
        HeaderValue::from_static("text/event-stream;q=0.001"),
    );
    let admit = |path| {
        app.admit(&Head {
            method: &Method::GET,
            path,
            query: "",
            headers: &headers,
            peer: None,
        })
        .unwrap()
    };

    assert!(!admit("/unary").events);
    assert!(admit("/stream").events);
}

#[test]
fn list_returns_exact_bytes_per_tenant() {
    let app = orders();
    let blue = get(&app, "limit=2", &["Bearer demo-blue"]);
    assert_eq!(blue.status, 200);
    assert_eq!(
        blue.body,
        r#"{"rows":[{"id":2,"customer_name":"Blue Two"},{"id":1,"customer_name":"Blue One"}],"next_cursor":null}"#
    );
    let green = get(&app, "limit=1", &["bearer demo-green"]);
    assert_eq!(
        green.body,
        r#"{"rows":[{"id":2,"customer_name":"Green Two"}],"next_cursor":null}"#
    );
    let none = get(&app, "", &["Bearer demo-empty"]);
    assert_eq!(none.body, r#"{"rows":[],"next_cursor":null}"#);
}

#[test]
fn credentials_must_be_one_known_token() {
    let app = orders();
    let blue = "Bearer demo-blue";
    for auth in [
        &[][..],
        &["Bearer demo-unknown"],
        &["Bearer "],
        &["Bearer"],
        &["Basic demo-blue"],
        &["Bearer demo-blu"],
        &["Bearer demo-blue "],
        &[blue, "Bearer demo-green"],
        &[blue, blue],
    ] {
        let response = get(&app, "", auth);
        assert_eq!(response.status, 401, "{auth:?}");
        assert_eq!(header(&response, WWW_AUTHENTICATE), "Bearer");
        assert_eq!(
            response.body,
            r#"{"error":{"code":"E_UNAUTHORIZED","message":"send one valid bearer token"}}"#
        );
    }
}

#[test]
fn live_identity_is_owned_by_the_call_and_bearer_size_is_bounded() {
    struct Live;
    impl IdentityAuthenticator for Live {
        fn verify(&self, token: &[u8]) -> Result<Arc<Identity>, Refusal> {
            let user = token.len().to_string();
            Ok(Arc::new(Identity::new("blue".into(), user, Vec::new(), None)))
        }
    }
    let route = Route::new(Method::GET, "/", |call, _| {
        assert!(call.caller.is_none());
        let identity = call.identity.unwrap();
        assert_eq!(identity.tenant, "blue");
        Reply::Now(Response::empty(http::StatusCode::OK).body(identity.user_id.clone()))
    })
    .identity_bearer(Arc::new(Live));
    let app = App::new(vec![route]).unwrap();
    let bearer = |size| format!("Bearer {}", "x".repeat(size));
    let allowed = send(&app, Method::GET, "/", "", &[&bearer(8192)]);
    assert_eq!(allowed.body, "8192");
    let refused = send(&app, Method::GET, "/", "", &[&bearer(8193)]);
    let missing = send(&app, Method::GET, "/", "", &[]);
    assert_eq!(refused.status, 401);
    assert_eq!(refused.body, missing.body);
    assert_eq!(refused.headers, missing.headers);
}

#[test]
fn permission_is_required_before_dispatch_in_both_authentication_modes() {
    struct Live;
    impl IdentityAuthenticator for Live {
        fn verify(&self, token: &[u8]) -> Result<Arc<Identity>, Refusal> {
            let name = std::str::from_utf8(token).map_err(|_| Refusal::Unknown)?;
            let identity = Identity::new("blue".into(), "user".into(), vec![name.into()], None);
            Ok(Arc::new(identity))
        }
    }

    struct Fixed;
    impl Authenticator for Fixed {
        fn verify(&self, token: &[u8]) -> Option<Caller> {
            let id = u32::from(token == b"orders:read");
            Some(Caller { id, tenant: 0 })
        }

        fn permits(&self, caller: Caller, permission: &str) -> bool {
            caller.id == 1 && permission == "orders:read"
        }
    }

    let route = || {
        Route::new(Method::GET, "/", |_, _| {
            Reply::Now(Response::empty(http::StatusCode::OK))
        })
        .query(QuerySchema::new(vec![
            Param::int("limit", 1, 2).or(Value::Int(1)),
        ]))
        .allow("orders:read")
    };
    assert!(matches!(
        App::new(vec![route()]),
        Err(BuildError::BadPermission(..))
    ));
    assert!(matches!(
        App::new(vec![route().allow("orders read").bearer(Arc::new(Fixed))]),
        Err(BuildError::BadPermission(..))
    ));
    for route in [
        route().identity_bearer(Arc::new(Live)),
        route().bearer(Arc::new(Fixed)),
    ] {
        let app = App::new(vec![route]).unwrap();
        let request = |query, headers: &[&str]| send(&app, Method::GET, "/", query, headers);
        assert_eq!(request("limit=9", &[]).status, 401);
        let denied = request("limit=9", &["Bearer orders:read-all"]);
        assert_eq!(denied.status, 403);
        assert_eq!(
            denied.body,
            r#"{"error":{"code":"E_FORBIDDEN","message":"request the permission required for this operation"}}"#
        );
        assert_eq!(request("limit=9", &["Bearer orders:read"]).status, 422);
        assert_eq!(request("limit=1", &["Bearer orders:read"]).status, 200);
    }
}

#[test]
fn checks_run_in_a_fixed_order() {
    let app = orders();
    let auth = ["Bearer demo-blue"];
    assert_eq!(
        send(&app, Method::GET, "/v1/missing", "limit=9", &[]).status,
        404
    );
    assert_eq!(
        send(&app, Method::GET, "/v1/orders/", "", &auth).status,
        404
    );
    let post = send(&app, Method::POST, "/v1/orders", "limit=9", &[]);
    assert_eq!(post.status, 405);
    assert_eq!(header(&post, ALLOW), "GET");
    assert_eq!(get(&app, "limit=9", &[]).status, 401);
    assert_eq!(get(&app, "limit=9", &auth).status, 422);
}

#[test]
fn bad_queries_are_refused() {
    let app = orders();
    let long = format!("limit=2{}", "&".repeat(1018));
    // Read, and a value breaks a rule.
    let broken = [
        "limit=3",
        "limit=0",
        "limit=01",
        "limit=+1",
        "limit=-0",
        "limit=-1",
        "limit=",
        "=1",
        "limit=1&limit=2",
        "tenant=green",
        "limit=1&tenant=green",
        "limit=99999999999999999999",
    ];
    // Not a query string at all.
    let unreadable = [
        "limit",
        "limit=1&",
        "&limit=1",
        "limit=%ff",
        "limit=%3",
        "limit=%zz",
        &long,
    ];
    let cases = broken
        .into_iter()
        .map(|query| (query, 422))
        .chain(unreadable.into_iter().map(|query| (query, 400)));
    for (query, status) in cases {
        assert_eq!(
            get(&app, query, &["Bearer demo-blue"]).status,
            status,
            "{query}"
        );
    }
    for query in ["limit=%31", "%6cimit=2", ""] {
        assert_eq!(
            get(&app, query, &["Bearer demo-blue"]).status,
            200,
            "{query}"
        );
    }
}

/// The values of a query string alone, without headers.
fn read(schema: &QuerySchema, raw: &str) -> Result<Vec<Value>, Vec<v2_schema::Problem>> {
    let values = |data| match data {
        v2_schema::Data::Value(value) => value,
        other => panic!("not one value: {other:?}"),
    };
    schema.parse(raw, &http::HeaderMap::new()).map(|all| all.into_iter().map(values).collect())
}

#[test]
fn schema_handles_required_text_and_order() {
    let schema = QuerySchema::new(vec![Param::text("q", 4), Param::int("n", -5, 5)]);
    assert_eq!(
        read(&schema, "n=-5&q=a%2Bb").unwrap(),
        [text("a+b"), Value::Int(-5)]
    );
    assert!(read(&schema, "n=1").is_err(), "q is required");
    assert!(read(&schema, "n=1&q=12345").is_err(), "q is too long");
}

#[test]
fn query_plus_is_a_space_and_path_plus_stays() {
    let schema = QuerySchema::new(vec![Param::text("q", 8), Param::int("n", -5, 5)]);
    assert_eq!(
        read(&schema, "n=1&q=a+b").unwrap(),
        [text("a b"), Value::Int(1)],
        "a plus in a query value is a space"
    );
    assert_eq!(
        read(&schema, "n=1&q=a+%2B+b").unwrap(),
        [text("a + b"), Value::Int(1)],
        "%2B is a real plus"
    );
    assert_eq!(
        read(&schema, "n=1&q=%2B").unwrap(),
        [text("+"), Value::Int(1)]
    );
    assert!(
        read(&schema, "n=1&q+x=1").is_err(),
        "a plus in a name is a space, so the name is unknown"
    );
    let app = App::new(vec![Route::new(Method::GET, "/items/{name}", |call, _| {
        let same = call.path.first() == Some(&text("a+b"));
        let status = if same {
            http::StatusCode::OK
        } else {
            http::StatusCode::BAD_REQUEST
        };
        Reply::Now(Response::empty(status))
    })])
    .unwrap();
    let path = send(&app, Method::GET, "/items/a+b", "", &[]);
    assert_eq!(path.status, 200, "a plus in the path stays a plus");
}

#[test]
fn text_limits_count_characters() {
    let schema = QuerySchema::new(vec![Param::text("q", 3)]);
    assert_eq!(
        read(&schema, "q=%C3%A9%C3%A8%C3%A0").unwrap(),
        [text("\u{e9}\u{e8}\u{e0}")],
        "three characters of two bytes each fit a limit of three"
    );
    assert!(
        read(&schema, "q=%C3%A9%C3%A8%C3%A0x").is_err(),
        "four characters"
    );
}

fn echo(name: &'static str) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    move |call, _| {
        let parts: Vec<String> = call
            .path
            .iter()
            .map(|part| match part {
                Value::Text(text) => text.to_string(),
                other => format!("{other:?}"),
            })
            .collect();
        let out = format!("{name}:{}", parts.join("|"));
        Reply::Now(Response::json(out.into_bytes()))
    }
}

#[test]
fn router_prefers_fixed_segments_and_backtracks() {
    let app = App::new(vec![
        Route::new(Method::GET, "/orders/{id}", echo("one")),
        Route::new(Method::DELETE, "/orders/{id}", echo("delete")),
        Route::new(Method::GET, "/orders/recent", echo("recent")),
        Route::new(Method::GET, "/{kind}/recent/{day}", echo("day")),
        Route::new(Method::GET, "/orders/recent/list", echo("list")),
    ])
    .unwrap();
    let body = |path: &str| {
        let response = send(&app, Method::GET, path, "", &[]);
        String::from_utf8(response.body.to_vec()).unwrap()
    };
    assert_eq!(body("/orders/7"), "one:7");
    assert_eq!(body("/orders/a%2Fb"), "one:a/b");
    assert_eq!(body("/orders/recent"), "recent:");
    assert_eq!(body("/orders/recent/list"), "list:");
    assert_eq!(body("/orders/recent/monday"), "day:orders|monday");
    for path in ["/orders/", "/orders", "/", "/orders/%ff", "/orders/7/8"] {
        assert_eq!(send(&app, Method::GET, path, "", &[]).status, 404, "{path}");
    }
    let put = send(&app, Method::PUT, "/orders/7", "", &[]);
    assert_eq!(header(&put, ALLOW), "GET, DELETE");
}

#[test]
fn path_values_are_typed() {
    let route = Route::new(Method::GET, "/orders/{id}", echo("one"));
    let app = App::new(vec![route.path_params(vec![Param::int("id", 1, 99)])]).unwrap();
    let ok = send(&app, Method::GET, "/orders/42", "", &[]);
    assert_eq!(ok.body, "one:Int(42)");
    for path in ["/orders/x", "/orders/0", "/orders/042", "/orders/100"] {
        let bad = send(&app, Method::GET, path, "", &[]);
        assert_eq!(bad.status, 422, "{path}");
    }
}

#[test]
fn wrong_routes_fail_at_startup() {
    let route = |path: &str| Route::new(Method::GET, path, echo("x"));
    for path in ["", "orders", "/a{b}", "/{}", "/{a", "/a?b"] {
        assert_eq!(
            App::new(vec![route(path)]).unwrap_err(),
            BuildError::BadPath(path.into())
        );
    }
    for (a, b) in [("/a", "/a"), ("/a/{x}", "/a/{y}")] {
        assert_eq!(
            App::new(vec![route(a), route(b)]).unwrap_err(),
            BuildError::Duplicate(Method::GET, b.into())
        );
    }
}

#[test]
fn json_strings_are_escaped() {
    let mut out = Vec::new();
    json::write_str(&mut out, "a\"b\\c\n\r\t\u{8}\u{c}\u{1f}\u{7f}é😀");
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "\"a\\\"b\\\\c\\n\\r\\t\\b\\f\\u001f\u{7f}é😀\""
    );
    let mut out = Vec::new();
    for value in [Value::Null, Value::Bool(false), Value::Int(i64::MIN)] {
        json::write_value(&mut out, &value);
    }
    assert_eq!(out, b"nullfalse-9223372036854775808");
}

#[test]
fn every_byte_at_every_position_is_escaped_rightly() {
    // Words of eight bytes are read at once, so the position matters.
    for code in (0..0x100).chain([0x1f600]) {
        let special = char::from_u32(code).unwrap();
        for at in 0..20 {
            let text = format!("{}{special}{}\u{1f}", "a".repeat(at), "b".repeat(20 - at));
            let mut out = Vec::new();
            json::write_str(&mut out, &text);
            let expected = serde_json::to_string(&text).unwrap();
            assert_eq!(
                String::from_utf8(out).unwrap(),
                expected,
                "{code:#x} at {at}"
            );
        }
    }
}

/// `down` cannot be judged, `bad` is not known, any other token is a caller.
struct Words;

impl IdentityAuthenticator for Words {
    fn verify(&self, token: &[u8]) -> Result<Arc<Identity>, Refusal> {
        match token {
            b"down" => Err(Refusal::Unavailable),
            b"bad" => Err(Refusal::Unknown),
            _ => {
                let names = vec!["read".to_owned()];
                Ok(Arc::new(Identity::new("t".into(), "u".into(), names, None)))
            }
        }
    }
}

#[test]
fn an_optional_route_takes_no_wrong_token_and_no_guess_when_it_cannot_judge() {
    let route = Route::new(Method::GET, "/", |call, _| {
        let known = if call.identity.is_some() { "yes" } else { "no" };
        Reply::Now(Response::empty(http::StatusCode::OK).body(known))
    })
    .identity_bearer(Arc::new(Words))
    .optional();
    let app = App::new(vec![route]).unwrap();
    let ask = |headers: &[&str]| send(&app, Method::GET, "/", "", headers);
    assert_eq!(ask(&[]).body, "no");
    assert_eq!(ask(&["Bearer bad"]).body, "no");
    assert_eq!(ask(&["Bearer good"]).body, "yes");
    assert_eq!(ask(&["Bearer down"]).status, 503);
}

#[test]
fn a_module_call_for_a_capped_caller_stays_inside_the_cap() {
    let route = |needs| {
        let ok = |_, _| Reply::Now(Response::empty(http::StatusCode::OK));
        Route::new(Method::GET, needs, ok)
            .identity_bearer(Arc::new(Words))
            .allow(if needs == "/read" { "read" } else { "write" })
    };
    let app = App::new(vec![route("/read"), route("/write")]).unwrap();
    let names = vec!["read".to_owned(), "write".to_owned()];
    let cap = Some(vec!["read".to_owned()]);
    let identity = Arc::new(Identity::new("t".into(), "u".into(), names, cap));
    let parts = || {
        Ok(InnerParts {
            path: Vec::new(),
            query: String::new(),
            body: Vec::new(),
            headers: Vec::new(),
        })
    };
    assert!(app.admit_inner(0, Some(identity.clone()), parts).is_ok());
    let refused = app.admit_inner(1, Some(identity), parts).unwrap_err();
    assert_eq!(refused.status, 403);
    assert_eq!(app.admit_inner(0, None, parts).unwrap_err().status, 401);
}

#[test]
fn an_idempotency_key_of_a_module_call_means_one_path() {
    let ok = |_, _| Reply::Now(Response::empty(http::StatusCode::OK));
    let route = Route::new(Method::POST, "/orders/{a}/{b}", ok)
        .path_params(vec![Param::text("a", 8), Param::text("b", 8)])
        .keyed(true);
    let app = App::new(vec![route]).unwrap();
    let line = |a: &str, b: &str| {
        let parts = InnerParts {
            path: vec![a.into(), b.into()],
            query: String::new(),
            body: Vec::new(),
            headers: vec![("idempotency-key".into(), "k1".into())],
        };
        let (call, _) = app.admit_inner(0, None, || Ok(parts)).unwrap();
        call.key.expect("a key").request.to_string()
    };
    assert_eq!(line("1", "2"), "POST /orders/1/2?");
    assert_ne!(line("1", "2"), line("1", "3"));
    // A slash in a value cannot make two calls read as one.
    assert_ne!(line("a/b", "c"), line("a", "b/c"));
}

#[test]
fn a_stream_is_opened_only_as_a_stream_and_under_the_checks_of_a_call() {
    let route = |path: &str, streams| {
        let ok = |_, _| Reply::Now(Response::empty(http::StatusCode::OK));
        Route::new(Method::GET, path, ok)
            .identity_bearer(Arc::new(Words))
            .allow("write")
            .streams(streams)
    };
    let app = App::new(vec![route("/once", false), route("/stream", true)]).unwrap();
    let parts = || {
        Ok(InnerParts {
            path: Vec::new(),
            query: String::new(),
            body: Vec::new(),
            headers: Vec::new(),
        })
    };
    let who = |names: &[&str]| {
        let names = names.iter().map(|&name| name.to_owned()).collect();
        Some(Arc::new(Identity::new("t".into(), "u".into(), names, None)))
    };
    assert!(app.admit_inner_stream(1, who(&["write"]), parts).is_ok());
    assert_eq!(app.admit_inner_stream(1, None, parts).unwrap_err().status, 401);
    assert_eq!(app.admit_inner_stream(1, who(&[]), parts).unwrap_err().status, 403);
    assert_eq!(app.admit_inner_stream(0, who(&["write"]), parts).unwrap_err().status, 422);
    assert_eq!(app.admit_inner(1, who(&["write"]), parts).unwrap_err().status, 422);
}

#[test]
fn a_fresh_route_asks_for_a_recent_login_from_a_request_and_from_a_module() {
    /// The token is the age of the login in seconds, `none` for an unknown one.
    struct Aged;
    impl IdentityAuthenticator for Aged {
        fn verify(&self, token: &[u8]) -> Result<Arc<Identity>, Refusal> {
            let text = std::str::from_utf8(token).map_err(|_| Refusal::Unknown)?;
            let now = std::time::UNIX_EPOCH.elapsed().map_err(|_| Refusal::Unknown)?.as_secs() as i64;
            let at = text.parse::<i64>().ok().map(|age| now - age);
            let identity = Identity::new("t".into(), "u".into(), vec!["send".into()], None);
            Ok(Arc::new(identity.with_authenticated(at)))
        }
    }

    struct Fixed;
    impl Authenticator for Fixed {
        fn verify(&self, _: &[u8]) -> Option<Caller> {
            Some(Caller { id: 0, tenant: 0 })
        }
    }

    let route = || Route::new(Method::GET, "/", |_, _| Reply::Now(Response::empty(http::StatusCode::OK)));
    assert!(matches!(App::new(vec![route().fresh(300)]), Err(BuildError::BadPermission(..))));

    let app = App::new(vec![route().identity_bearer(Arc::new(Aged)).fresh(900).fresh(300)]).unwrap();
    assert_eq!(send(&app, Method::GET, "/", "", &["Bearer 10"]).status, 200);
    for old in ["Bearer 301", "Bearer none"] {
        let refused = send(&app, Method::GET, "/", "", &[old]);
        assert_eq!(refused.status, 401, "{old}");
        let challenge = refused.headers.iter().find(|(name, _)| *name == WWW_AUTHENTICATE).unwrap();
        assert_eq!(
            challenge.1,
            "Bearer error=\"insufficient_user_authentication\", \
             error_description=\"More recent authentication is required\", max_age=\"300\""
        );
    }
    assert_eq!(send(&app, Method::GET, "/", "", &[]).status, 401);

    let parts = || Ok(InnerParts { path: Vec::new(), query: String::new(), body: Vec::new(), headers: Vec::new() });
    let aged = |token: &[u8]| Aged.verify(token).unwrap();
    assert!(app.admit_inner(0, Some(aged(b"10")), parts).is_ok());
    assert_eq!(app.admit_inner(0, Some(aged(b"400")), parts).unwrap_err().status, 401);

    // The clock of the app, which a test of its modules moves, counts.
    let hour_later = || std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    let app = App::new(vec![route().identity_bearer(Arc::new(Aged)).fresh(300)]).unwrap().with_clock(hour_later);
    assert_eq!(send(&app, Method::GET, "/", "", &["Bearer 10"]).status, 401);

    // A numbered caller stands for no login.
    let app = App::new(vec![route().bearer(Arc::new(Fixed)).fresh(300)]).unwrap();
    assert_eq!(send(&app, Method::GET, "/", "", &["Bearer x"]).status, 401);
}

/// Counts on another computer: here the answer is always no.
struct Refusing;

impl RateStore for Refusing {
    fn take(&self, _: [u8; 32], _: RouteRate) -> Result<(), RateRefusal> {
        Ok(())
    }

    fn ask(&self, _: [u8; 32], _: RouteRate) -> Result<Option<RateCheck>, RateRefusal> {
        Ok(Some(Box::pin(async { Err(RateRefusal::Busy) })))
    }
}

#[test]
fn a_worded_refusal_waits_for_a_shared_rate() {
    let made = Arc::new(AtomicUsize::new(0));
    let seen = made.clone();
    let route = Route::new(Method::POST, "/a", |_, _| Reply::Now(Response::empty(http::StatusCode::OK)))
        .caller_rate(RouteRate::new(5, 60).unwrap(), Arc::new(Refusing))
        .query(QuerySchema::new(vec![Param::int("n", 0, 9)]))
        .json_body(Some(v2_schema::Type::Int { min: 0, max: 9 }))
        .on_refused(Arc::new(move |_, _, response| {
            seen.fetch_add(1, Ordering::SeqCst);
            Reply::Now(response)
        }));
    let app = App::new(vec![route]).unwrap();
    // A wrong query is refused at admission, a wrong body when it is read.
    for (query, body) in [("n=x", "1"), ("n=1", "\"x\"")] {
        let mut headers = HeaderMap::new();
        headers.insert(http::header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let head = Head { method: &Method::POST, path: "/a", query, headers: &headers, peer: None };
        let call = app.admit(&head).unwrap_or_else(|no| panic!("assert {query}: {} {:?}", no.status, no.body));
        let reply = app.run(call, Bytes::from(body));
        assert_eq!(made.load(Ordering::SeqCst), 0, "{query} {body}: made before the count");
        let Reply::Later(mut work) = reply else { panic!("the count is not done") };
        let Poll::Ready(response) = work.as_mut().poll(&mut Context::from_waker(Waker::noop())) else {
            panic!("the count is ready")
        };
        assert_eq!(response.status, 503);
        assert_eq!(made.load(Ordering::SeqCst), 0, "{query} {body}: made for a refused count");
    }
}

#[test]
fn a_slow_body_does_not_shrink_the_adaptive_gate_but_slow_work_does() {
    use std::time::Duration;
    let body_ms = Arc::new(AtomicUsize::new(0));
    let work_ms = Arc::new(AtomicUsize::new(0));
    let waits = (body_ms.clone(), work_ms.clone());
    let upload = move |call: Call, _| {
        let arrived = call.body_arrived.clone().expect("the route reads its body in pieces");
        let body = Duration::from_millis(waits.0.load(Ordering::Relaxed) as u64);
        let work = Duration::from_millis(waits.1.load(Ordering::Relaxed) as u64);
        Reply::Later(Box::pin(async move {
            std::thread::sleep(body);
            arrived.arrived();
            std::thread::sleep(work);
            Response::empty(http::StatusCode::OK)
        }))
    };
    let limit = AdaptiveLimit::new(1, 2, Duration::from_millis(100)).unwrap();
    let route = Route::new(Method::POST, "/up", upload).request(true).body_flow(true).adaptive_limit(limit);
    let app = App::new(vec![route]).unwrap();
    let parts = || Ok(InnerParts { path: Vec::new(), query: String::new(), body: Vec::new(), headers: Vec::new() });
    let admit = || app.admit_inner(0, None, parts);
    let eight = || {
        std::thread::sleep(Duration::from_millis(110));
        for _ in 0..8 {
            let (call, body) = admit().expect("a place");
            match app.run(call, body) {
                Reply::Later(mut work) => {
                    let ready = work.as_mut().poll(&mut Context::from_waker(Waker::noop()));
                    assert!(matches!(ready, Poll::Ready(response) if response.status == 200));
                }
                Reply::Now(response) => assert_eq!(response.status, 200),
            }
        }
    };
    let places = || {
        let first = admit();
        let second = admit();
        usize::from(first.is_ok()) + usize::from(second.is_ok())
    };
    // Full once and fast after it: the gate grows to two.
    assert_eq!(places(), 1);
    eight();
    assert_eq!(places(), 2);
    body_ms.store(150, Ordering::Relaxed);
    eight();
    assert_eq!(places(), 2, "slow clients are not slow work");
    body_ms.store(0, Ordering::Relaxed);
    work_ms.store(150, Ordering::Relaxed);
    eight();
    assert_eq!(places(), 1, "slow work still shrinks it");
}
