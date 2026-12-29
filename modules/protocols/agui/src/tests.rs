use super::*;

const INPUT: &[u8] = br#"{"threadId":"test","runId":"test","messages":[],"tools":[],"state":{},"forwardedProps":{"operation":"Orders.read","arguments":{}}}"#;

fn route(name: &str, read: bool, stream: bool) -> Val {
    Val::list([
        Val::Int(0), Val::from(name), Val::from("GET"), Val::from("/orders"), Val::Bool(read),
        Val::Bool(stream), Val::Bool(false), Val::from("orders:read"), Val::from("orders"), Val::from("{}"), Val::Null,
    ])
}

#[test]
fn catalogue_uses_only_unique_non_streaming_reads() {
    let asked = ["Orders.read".to_owned()];
    let accepted = catalog(&asked, &Val::list([route("Orders.read", true, false)])).unwrap();
    assert_eq!(accepted["Orders.read"].permission.as_deref(), Some("orders:read"));
    for invalid in [
        Val::list([route("Orders.write", false, false)]),
        Val::list([route("Orders.read", false, false)]),
        Val::list([route("Orders.read", true, true)]),
        Val::list([route("Orders.read", true, false), route("Orders.read", true, false)]),
    ] {
        assert!(catalog(&asked, &invalid).is_err());
    }
}

#[test]
fn framing_is_bounded_and_ends_with_one_terminal_event() {
    let input = Input::parse(INPUT).unwrap();
    for (answer, end) in [(Some("hello\nworld"), "RUN_FINISHED"), (None, "RUN_ERROR")] {
        let Reply::Value(Val::List(parts)) = stream(&input, "{}", answer) else { panic!("HTTP reply") };
        let Val::Bytes(bytes) = &parts[2] else { panic!("SSE bytes") };
        let text = std::str::from_utf8(bytes).unwrap();
        let events: Vec<Value> = text.lines().filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str(line.strip_prefix("data: ").unwrap()).unwrap())
            .collect();
        assert_eq!(events.first().unwrap()["type"], "RUN_STARTED");
        assert_eq!(events.last().unwrap()["type"], end);
        assert_eq!(events.len(), if answer.is_some() { 6 } else { 2 });
    }
    assert!(frame(json!({"text":"é".repeat(MAX_EVENT)})).is_none());
}

#[test]
fn requests_cannot_supply_callers_or_tool_templates() {
    let valid = std::str::from_utf8(INPUT).unwrap();
    assert!(Input::parse(valid.replace(r#""messages":[]"#, r#""messages":[{}]"#).as_bytes()).is_none());
    assert!(Input::parse(valid.replace(r#""tools":[]"#, r#""tools":[{"url":"https://elsewhere.example"}]"#).as_bytes()).is_none());
    assert!(Input::parse(valid.replace(r#""messages":[]"#, r#""tenant":"other","messages":[]"#).as_bytes()).is_none());
}
