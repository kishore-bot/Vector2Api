//! Reading and refusing messages, and writing answers. Compiled with clippy; run
//! when the owner says so.

use crate::{Fault, Id, Limits, error, read, result};

fn fault(body: &str) -> Option<Fault> {
    read(body.as_bytes(), &Limits::default()).err()
}

#[test]
fn a_request_keeps_its_id_and_params_as_text() {
    let body = br#"{"jsonrpc":"2.0","id":"a-1","method":"tools/call","params":{"x":[1, 2]}}"#;
    let message = read(body, &Limits::default()).expect("valid");
    assert_eq!(message.id.expect("id").raw(), "\"a-1\"");
    assert_eq!(message.method, "tools/call");
    assert_eq!(message.params.expect("params").get(), r#"{"x":[1, 2]}"#);
}

#[test]
fn a_notification_has_no_id_and_a_null_id_is_refused() {
    let note = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    assert!(read(note, &Limits::default()).expect("valid").id.is_none());
    for id in ["null", "1.5", "1e3", "true", "[1]", "{}"] {
        let body = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"ping"}}"#);
        assert!(matches!(fault(&body), Some(Fault::Invalid(_))), "{id}");
    }
    assert!(fault(r#"{"jsonrpc":"2.0","id":-7,"method":"ping"}"#).is_none());
}

#[test]
fn refuses_what_is_not_one_message() {
    assert_eq!(fault("[]"), Some(Fault::Batch));
    assert_eq!(fault("{"), Some(Fault::Parse));
    assert_eq!(fault("[1,"), Some(Fault::Parse));
    for body in [
        "7",
        r#"{"id":1,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":""}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":[1]}"#,
        r#"{"jsonrpc":"2.0","id":1,"id":2,"method":"ping"}"#,
    ] {
        assert!(matches!(fault(body), Some(Fault::Invalid(_))), "{body}");
    }
}

#[test]
fn refuses_a_body_over_a_limit() {
    let limits = Limits { bytes: 64, depth: 4, ..Limits::default() };
    assert_eq!(read(&[b' '; 65], &limits).err(), Some(Fault::TooLarge));
    let deep = br#"{"params":{"a":[[[]]]}}"#;
    assert_eq!(read(deep, &limits).err(), Some(Fault::TooDeep));
    // Brackets inside a text do not count.
    let text = br#"{"jsonrpc":"2.0","method":"[[[[[["}"#;
    assert!(read(text, &limits).is_ok());
}

#[test]
fn writes_results_and_errors() {
    let written = result(Id::kept("3"), |out| out.extend_from_slice(b"{}"));
    assert_eq!(written, br#"{"jsonrpc":"2.0","id":3,"result":{}}"#);
    let written = error(None, -32700, "no \"text\"", Some("[1]"));
    assert_eq!(written, br#"{"jsonrpc":"2.0","error":{"code":-32700,"message":"no \"text\"","data":[1]}}"#);
}
