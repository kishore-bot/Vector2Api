//! The CORS rules of 1.0.0, and the `Vary` of every answer.

use super::*;

const APP: &str = "https://app.example.com";

fn rules(origins: &[&str], credentials: bool) -> CorsRules {
    let owned = |list: &[&str]| list.iter().map(|one| (*one).to_owned()).collect();
    CorsRules {
        origins: owned(origins),
        methods: owned(&["GET", "POST"]),
        headers: owned(&["content-type"]),
        expose: owned(&["x-total"]),
        credentials,
        max_age: 600,
    }
}

fn answer(cors: &Cors, origin: Option<&'static str>) -> HeaderMap {
    let origin = origin.map(HeaderValue::from_static);
    let mut headers = Vec::new();
    cors.answer(origin.as_ref(), &mut headers);
    headers.into_iter().collect()
}

fn request(pairs: &[(HeaderName, &'static str)]) -> HeaderMap {
    pairs
        .iter()
        .map(|(name, value)| (name.clone(), HeaderValue::from_static(value)))
        .collect()
}

#[test]
fn a_listed_origin_is_named_with_vary_credentials_and_expose() {
    let cors = Cors::new(rules(&[APP], true)).unwrap();
    let found = answer(&cors, Some("HTTPS://App.Example.com"));
    assert_eq!(found[ACCESS_CONTROL_ALLOW_ORIGIN], "HTTPS://App.Example.com");
    assert_eq!(found[VARY], "Origin");
    assert_eq!(found[ACCESS_CONTROL_ALLOW_CREDENTIALS], "true");
    assert_eq!(found[ACCESS_CONTROL_EXPOSE_HEADERS], "x-total");
}

#[test]
fn a_look_alike_origin_gets_only_the_vary() {
    let cors = Cors::new(rules(&[APP], true)).unwrap();
    let refused = [
        None,
        Some("null"),
        Some("https://app.example.com.attacker.net"),
        Some("https://evil.app.example.com"),
        Some("http://app.example.com"),
        Some("https://app.example.com:8443"),
    ];
    for origin in refused {
        let found = answer(&cors, origin);
        assert_eq!(found.len(), 1, "{origin:?}");
        assert_eq!(found[VARY], "Origin");
    }
}

#[test]
fn any_origin_is_the_same_star_for_every_request() {
    let cors = Cors::new(rules(&["*"], false)).unwrap();
    for origin in [None, Some("https://anything.example")] {
        let found = answer(&cors, origin);
        assert_eq!(found[ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        assert!(!found.contains_key(VARY));
        assert!(!found.contains_key(ACCESS_CONTROL_ALLOW_CREDENTIALS));
    }
}

#[test]
fn an_answer_with_its_own_origin_header_is_left_alone() {
    let cors = Cors::new(rules(&[APP], false)).unwrap();
    let own = HeaderValue::from_static("https://other.example");
    let mut headers = vec![(ACCESS_CONTROL_ALLOW_ORIGIN, own.clone())];
    cors.answer(Some(&HeaderValue::from_static(APP)), &mut headers);
    assert_eq!(headers, [(ACCESS_CONTROL_ALLOW_ORIGIN, own)]);
}

#[test]
fn a_preflight_answers_only_what_is_listed() {
    let cors = Cors::new(rules(&[APP], false)).unwrap();
    let ask = |origin, method, asked| {
        cors.preflight(&request(&[
            (ORIGIN, origin),
            (ACCESS_CONTROL_REQUEST_METHOD, method),
            (ACCESS_CONTROL_REQUEST_HEADERS, asked),
        ]))
    };
    let found: HeaderMap = ask(APP, "POST", "Content-Type").unwrap().into_iter().collect();
    assert_eq!(found[ACCESS_CONTROL_ALLOW_METHODS], "GET, POST");
    assert_eq!(found[ACCESS_CONTROL_ALLOW_HEADERS], "content-type");
    assert_eq!(found[ACCESS_CONTROL_MAX_AGE], "600");
    assert_eq!(ask("https://evil.example", "GET", ""), Err(NOT_ORIGIN));
    assert_eq!(ask(APP, "DELETE", ""), Err(NOT_METHOD));
    assert_eq!(ask(APP, "POST", "content-type, x-admin"), Err(NOT_HEADER));
}

#[test]
fn a_preflight_asks_for_at_most_32_headers() {
    let cors = Cors::new(rules(&[APP], false)).unwrap();
    let many = vec!["content-type"; MAX_REQUESTED + 1].join(",");
    let mut headers = request(&[(ORIGIN, APP), (ACCESS_CONTROL_REQUEST_METHOD, "GET")]);
    headers.insert(ACCESS_CONTROL_REQUEST_HEADERS, HeaderValue::from_str(&many).unwrap());
    assert_eq!(cors.preflight(&headers), Err(NOT_HEADER));
}

#[test]
fn only_options_with_origin_and_method_is_a_preflight() {
    let both = request(&[(ORIGIN, APP), (ACCESS_CONTROL_REQUEST_METHOD, "GET")]);
    assert!(is_preflight(&Method::OPTIONS, &both));
    assert!(!is_preflight(&Method::GET, &both));
    assert!(!is_preflight(&Method::OPTIONS, &request(&[(ORIGIN, APP)])));
}
