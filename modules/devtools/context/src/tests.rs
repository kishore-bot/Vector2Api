//! The protocol, the index, the search and the decisions.

use serde_json::{Value, json};
use v2_devtools_core::python;

use crate::asked::Asked;
use crate::tools::Project;
use crate::{decisions, index, protocol, search, tools};

fn ask(message: Value) -> Option<Value> {
    let project = Project { root: "/nowhere".into(), app: "/nowhere".into(), home: "/nowhere".into(), asked: Asked::off() };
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
    assert_eq!(answer["result"]["tools"].as_array().map(Vec::len), Some(11));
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
    let root = tempfile::tempdir().expect("project");
    let add = |title, why, replaces| decisions::write(root.path(), decisions::Draft {
        title,
        why,
        kind: "decision",
        about: &[],
        replaces,
    });
    add("Refunds are jobs", "They may take long.", None).expect("write");
    add("Refunds are requests", "Faster now.", Some("0001")).expect("write");
    let listed = decisions::list(root.path(), "", false).expect("list").text;
    assert!(listed.contains("0002") && !listed.contains("0001 "), "{listed}");
    assert!(add("x y", "password = fixture-secret-only", None).is_err());
    assert!(add("x y", "z", Some("0009")).is_err());
}

#[test]
fn dates() {
    assert_eq!(decisions::date(0), (1970, 1, 1));
    assert_eq!(decisions::date(20_814), (2026, 12, 27));
}

#[test]
fn a_tool_call_is_noted_without_its_words() {
    let app = tempfile::tempdir().expect("app");
    std::fs::write(app.path().join("vector.toml"), "").expect("file");
    let asked = Asked::new(Some(app.path()));
    let project = Project { root: app.path().into(), app: app.path().into(), home: app.path().into(), asked };
    let call = |name: &str, words: &str| tools::call(&project, name, &json!({ "words": words }));
    assert!(call("decisions", "MARK-words").is_some());
    assert!(call("MARK-tool", "x").is_none());
    let seen = v2_agent_journal::read(app.path(), true).coding;
    let names: Vec<&str> = seen.iter().map(|one| one.tool.as_str()).collect();
    assert!(names.contains(&"decisions") && names.contains(&"unknown tool"), "{names:?}");
    assert!(!serde_json::to_string(&seen).expect("json").contains("MARK"));
}

#[test]
fn the_app_in_a_folder_below_is_found() {
    let root = tempfile::tempdir().expect("project");
    let app = root.path().join("services/shop");
    std::fs::create_dir_all(&app).expect("folders");
    std::fs::write(app.join("vector.toml"), "").expect("file");
    let asked = Asked::new(crate::asked::app_of(root.path(), root.path()).as_deref());
    asked.done("map", asked.start(), true);
    assert_eq!(v2_agent_journal::read(&app, true).coding.len(), 1);
}

#[test]
fn the_guide_finds_the_page_the_section_and_an_example() {
    let jobs = crate::guide::answer("jobs");
    assert!(jobs.starts_with("From docs/jobs.md") && jobs.contains("@job("), "{jobs}");
    let passkey = crate::guide::answer("somebody is locked out of login");
    assert!(passkey.contains("stop_two_step"), "{passkey}");
    assert!(crate::guide::answer("slow plain code in threads").contains("@on(blocking)"));
    assert!(crate::guide::answer("qwertyuiop").starts_with("No page speaks of that"));
    assert!(crate::guide::answer(" ").contains("Pages: "));
}

#[test]
fn finish_runs_the_tests_of_what_changed() {
    let at = tempfile::tempdir().expect("a folder");
    let app = at.path().join("shop");
    for file in ["features/orders/unit.py", "features/orders/test_orders.py", "features/pay/test_pay.py", "tests/test_orders_flow.py",
                 "core/clock.py", ".venv/lib/test_other.py"] {
        let path = app.join(file);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("made");
        std::fs::write(path, "").expect("written");
    }
    std::fs::write(app.join("vector.toml"), "").expect("written");
    let names = |changed: &[&str]| -> Vec<String> {
        let changed: Vec<String> = changed.iter().map(|one| (*one).to_owned()).collect();
        let found = crate::finish::tests_of(at.path(), &app, &changed);
        found.iter().map(|one| one.file_name().expect("a name").to_string_lossy().into_owned()).collect()
    };
    assert_eq!(names(&["shop/features/orders/unit.py"]), ["test_orders.py", "test_orders_flow.py"]);
    assert_eq!(names(&["shop/core/clock.py"]).len(), 3);
    assert!(names(&["README.md", "other/x.py"]).is_empty());
    // Found from inside, and from the top when it is the only one.
    let app = crate::asked::real(&app);
    assert_eq!(crate::asked::app_of(&app.join("features/orders"), at.path()).as_ref(), Some(&app));
    assert_eq!(crate::asked::app_of(at.path(), at.path()), Some(app));
}
