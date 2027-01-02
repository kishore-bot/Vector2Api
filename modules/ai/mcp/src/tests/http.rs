use super::fixtures::{JSON_HEADERS, config, request};
use crate::http::{Auth, Web, check};
use crate::settings::Config;

fn settings() -> Config {
    config(&[
        ("tools", r#"["Orders.get"]"#),
        ("origins", r#"["https://app.example"]"#),
        ("permission", "mcp.use"),
        ("resource", "https://api.example/mcp"),
        ("authorization_servers", r#"["https://id.example"]"#),
    ])
    .expect("settings")
}

fn status(web: &Web) -> u16 {
    match web {
        Web::Json(_) => 200,
        Web::Other { status, .. } => *status,
    }
}

#[test]
fn refuses_a_foreign_origin_an_unknown_caller_and_a_missing_scope() {
    let config = settings();
    let auth = Auth::new(&config);
    let foreign = [("origin", "https://evil.example")];
    assert_eq!(check(&config, &auth, &request(&foreign, "")).map_err(|web| status(&web)).err(), Some(403));

    let mut unknown = request(&JSON_HEADERS, "");
    unknown.caller = None;
    let Err(Web::Other { status: 401, headers, .. }) = check(&config, &auth, &unknown) else {
        panic!("no 401");
    };
    assert_eq!(
        headers[0].1,
        "Bearer resource_metadata=\"https://api.example/.well-known/oauth-protected-resource/mcp\", scope=\"mcp.use\""
    );

    let Err(Web::Other { status: 403, headers, .. }) = check(&config, &auth, &request(&JSON_HEADERS, "")) else {
        panic!("no 403");
    };
    assert!(headers[0].1.starts_with("Bearer error=\"insufficient_scope\""));
}

#[test]
fn asks_for_json_and_for_both_answers() {
    let config = config(&[("tools", r#"["Orders.get"]"#)]).expect("settings");
    let auth = Auth::new(&config);
    assert_eq!(auth.unknown, "Bearer");
    assert!(!auth.metadata);
    let code = |headers: &[(&str, &str)]| check(&config, &auth, &request(headers, "")).err().map(|web| status(&web));
    assert_eq!(code(&[("accept", "application/json, text/event-stream")]), Some(415));
    assert_eq!(code(&[("content-type", "application/json"), ("accept", "application/json")]), Some(406));
    assert_eq!(code(&JSON_HEADERS), None);
}

#[test]
fn an_allowed_origin_passes_and_the_metadata_names_the_server() {
    let config = settings();
    let auth = Auth::new(&config);
    let mut headers = JSON_HEADERS.to_vec();
    headers.push(("origin", "https://APP.example"));
    let mut allowed = request(&headers, "");
    allowed.caller = Some(super::fixtures::caller(&["mcp.use"]));
    assert!(check(&config, &auth, &allowed).is_ok());

    let document: serde_json::Value = serde_json::from_slice(&crate::http::metadata(&config, &["orders:read", "mcp.use", "orders:read"])).expect("JSON");
    assert_eq!(document["resource"], "https://api.example/mcp");
    assert_eq!(document["authorization_servers"][0], "https://id.example");
    assert!(auth.metadata);
    assert_eq!(document["scopes_supported"], serde_json::json!(["mcp.use", "orders:read"]));
}
