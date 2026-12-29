use crate::http::Web;
use crate::outcome::of;
use crate::protocol::{Era, Pending};

fn pending(era: Era, hidden: bool) -> Pending {
    Pending { id: "1".into(), era, tool: "Orders.get".into(), number: 0, handle: 1, input: Vec::new(), hidden }
}

fn shown(web: Web) -> serde_json::Value {
    let Web::Json(body) = web else {
        panic!("not 200");
    };
    serde_json::from_slice(&body).expect("JSON")
}

#[test]
fn an_answer_is_text_and_structured_content() {
    let found = shown(of(&pending(Era::Modern, false), 200, br#"[1,2]"#, 1024));
    assert_eq!(found["result"]["content"][0]["text"], "[1,2]");
    assert_eq!(found["result"]["structuredContent"][1], 2);
    assert_eq!(found["result"]["isError"], false);
    let legacy = shown(of(&pending(Era::Legacy, false), 200, br#"[1,2]"#, 1024));
    assert!(legacy["result"].get("structuredContent").is_none());
}

#[test]
fn errors_of_the_route_are_results_and_server_faults_say_nothing() {
    let found = shown(of(&pending(Era::Modern, false), 422, b"wrong id", 1024));
    assert_eq!(found["result"]["isError"], true);
    assert_eq!(found["result"]["content"][0]["text"], "wrong id");
    let found = shown(of(&pending(Era::Modern, false), 500, b"secret table name", 1024));
    assert!(!found.to_string().contains("secret"));
    let found = shown(of(&pending(Era::Modern, true), 403, b"no", 1024));
    assert_eq!(found["error"]["code"], -32602);
}

#[test]
fn a_long_answer_is_cut_and_says_so() {
    let body = "é".repeat(1000);
    let found = shown(of(&pending(Era::Modern, false), 200, body.as_bytes(), 1025));
    let text = found["result"]["content"][0]["text"].as_str().expect("text");
    assert!(text.contains("2000 bytes") && text.ends_with('é'));
    assert_eq!(found["result"]["isError"], true);
    assert!(found["result"].get("structuredContent").is_none());
}
