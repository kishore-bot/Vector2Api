use super::fixtures::{JSON_HEADERS, caller, catalogue, request};
use crate::http::Web;
use crate::protocol::{Step, step};

const META: &str = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}"#;

fn run(extra: &[(&str, &str)], body: &str, permissions: &[&'static str]) -> Step {
    let headers: Vec<_> = JSON_HEADERS.iter().chain(extra).copied().collect();
    step(&catalogue(), &request(&headers, body), &caller(permissions))
}

fn answer(step: &Step) -> (u16, serde_json::Value) {
    let (status, body) = match step {
        Step::Reply(Web::Json(body)) => (200, Some(body)),
        Step::Reply(Web::Other { status, body, .. }) => (*status, body.as_ref()),
        Step::Call(_) => panic!("a call"),
    };
    (status, body.map_or(serde_json::Value::Null, |body| serde_json::from_slice(body).expect("JSON")))
}

fn modern(method: &str) -> [(&'static str, &str); 2] {
    [("mcp-protocol-version", "2026-07-28"), ("mcp-method", method)]
}

#[test]
fn a_call_keeps_the_arguments_as_they_were_written() {
    let body = format!(
        r#"{{"jsonrpc":"2.0","id":"a","method":"tools/call","params":{{"name":"Orders.get","arguments":{{"id": 1}},{META}}}}}"#
    );
    let mut headers = modern("tools/call").to_vec();
    headers.push(("mcp-name", "=?base64?T3JkZXJzLmdldA==?="));
    let Step::Call(pending) = run(&headers, &body, &["orders.read"]) else {
        panic!("no call");
    };
    assert_eq!(pending.input, br#"{"id": 1}"#);
    assert_eq!((pending.id.as_str(), pending.handle, pending.hidden), ("\"a\"", 7, false));

    headers[2] = ("mcp-name", "Orders.cancel");
    assert_eq!(answer(&run(&headers, &body, &[])).1["error"]["code"], -32020);
}

#[test]
fn the_headers_and_the_version_are_checked() {
    let list = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{{{META}}}}}"#);
    let (status, body) = answer(&run(&modern("tools/list"), &list, &[]));
    assert_eq!((status, &body["result"]["resultType"]), (200, &"complete".into()));
    assert_eq!(answer(&run(&modern("tools/call"), &list, &[])).1["error"]["code"], -32020);
    let bare = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    assert_eq!(answer(&run(&modern("tools/list"), bare, &[])).1["error"]["code"], -32602);
    let old = [("mcp-protocol-version", "1999-01-01")];
    let (status, body) = answer(&run(&old, bare, &[]));
    assert_eq!((status, &body["error"]["code"]), (400, &(-32022).into()));
    let ping = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":{{{META}}}}}"#);
    assert_eq!(answer(&run(&modern("ping"), &ping, &[])).0, 404);
}

#[test]
fn a_legacy_client_initializes_without_a_session() {
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{}}}"#;
    let (_, found) = answer(&run(&[], body, &[]));
    assert_eq!(found["result"]["protocolVersion"], "2025-06-18");
    assert!(found["result"].get("resultType").is_none());
    let note = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    assert_eq!(answer(&run(&[], note, &[])).0, 202);
}

#[test]
fn a_tool_that_is_not_named_is_unknown() {
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"Orders.delete"}}"#;
    let legacy = [("mcp-protocol-version", "2025-11-25")];
    assert_eq!(answer(&run(&legacy, body, &[])).1["error"]["code"], -32602);
}

#[test]
fn only_initialize_may_come_without_a_version_header() {
    let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let (status, body) = answer(&run(&[], list, &[]));
    assert_eq!((status, &body["error"]["code"]), (400, &(-32020).into()));
    let (status, body) = answer(&run(&[("mcp-protocol-version", "2025-06-18")], list, &[]));
    assert_eq!((status, body["result"]["tools"].is_array()), (200, true));
}
