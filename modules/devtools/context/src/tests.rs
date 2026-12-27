//! The protocol, the index, the search and the decisions.

use std::path::PathBuf;

use serde_json::{Value, json};
use v2_devtools_core::python;

use crate::tools::Project;
use crate::{decisions, index, protocol, search, tools};

fn ask(message: Value) -> Option<Value> {
    let project = Project { root: "/nowhere".into(), home: "/nowhere".into() };
    let answer = protocol::answer(&project, message.to_string().as_bytes())?;
    serde_json::from_slice(&answer).ok()
}

fn modern(method: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": { "_meta": {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28" } } })
}

#[test]
fn both_eras_of_the_protocol() {
    let answer = ask(modern("server/discover")).expect("answer");
    assert_eq!(answer["result"]["resultType"], "complete");
    let answer = ask(modern("tools/list")).expect("answer");
    assert_eq!(answer["result"]["tools"].as_array().map(Vec::len), Some(8));
    let old = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2025-06-18" } });
    assert_eq!(ask(old).expect("answer")["result"]["protocolVersion"], "2025-06-18");
    assert!(ask(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).is_none());
    let mut newer = modern("ping");
    newer["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = "2030-01-01".into();
    assert_eq!(ask(newer).expect("answer")["error"]["code"], -32022);
}

const UNIT: &str = "from vector2 import unit, query\n\
@unit\nclass Orders:\n    @query(path=\"/\", allow=\"orders.read\")\n    \
async def recent_orders(self): ...\n";

#[test]
fn routes_are_read_and_found_by_meaning() {
    let module = python::read(UNIT).expect("python");
    let mut items = Vec::new();
    index::items("features/orders/unit.py", &module, &mut items);
    let route = items.iter().find(|item| item.kind == "route").expect("route");
    assert_eq!(route.detail, "GET /orders allow=\"orders.read\"");
    assert_eq!(route.feature, "orders");
    assert_eq!(search::best(&items, "list purchases", 3).len(), 2);
    assert!(search::best(&items, "weather", 3).is_empty());
}

#[test]
fn problems_are_told_with_why_and_the_ways_out() {
    let answer = json!({ "format": 1, "problems": [
        { "code": "circle.events", "level": "warning", "text": "A -> A", "why": "never ends",
          "at": { "file": "a.py", "line": 3, "column": 1 }, "ideas": [{ "text": "best" }, { "text": "next" }] },
        { "code": "setting.cors", "level": "warning", "text": "open" }] });
    let told = tools::told(&answer, "circle.");
    assert!(told.starts_with("warning circle.events a.py:3: A -> A\n  why: never ends\n  1. best\n  2. next\n"));
    assert!(!told.contains("setting.cors"), "{told}");
}

#[test]
fn a_decision_is_new_and_holds_no_secret() {
    let root: PathBuf = std::env::temp_dir().join(format!("v2-context-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    decisions::write(&root, "Refunds are jobs", "They may take long.", "").expect("write");
    decisions::write(&root, "Refunds are requests", "Faster now.", "0001").expect("write");
    let listed = decisions::list(&root, "");
    assert!(listed.contains("0002") && !listed.contains("0001 "), "{listed}");
    assert!(decisions::write(&root, "x y", "password = hunter2hunter", "").is_err());
    assert!(decisions::write(&root, "x y", "z", "0009").is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn dates() {
    assert_eq!(decisions::date(0), (1970, 1, 1));
    assert_eq!(decisions::date(20_814), (2026, 12, 27));
}
