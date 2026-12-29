use super::fixtures::{Route, answer, catalogue, config, route};
use crate::catalogue::{Catalogue, rows};
use crate::protocol::Era;

fn refusal(pairs: &[(&str, &str)], routes: &[Route]) -> String {
    let config = config(pairs).expect("settings");
    let answer = answer(routes);
    Catalogue::new(&config, &rows(&answer).expect("rows")).expect_err("refused")
}

#[test]
fn refuses_each_route_that_cannot_be_a_tool() {
    let read = [("tools", r#"["Orders.get"]"#)];
    let write = [("writes", r#"["Orders.get"]"#)];
    let text = refusal(&[("tools", r#"["Orders.gat"]"#)], &[route("Orders.get", true, None)]);
    assert!(text.contains("Orders.gat") && text.contains("Did you mean Orders.get"), "{text}");
    let mut stream = route("Orders.get", true, None);
    stream.stream = true;
    assert!(refusal(&read, &[stream]).contains("stream"));
    let mut public = route("Orders.get", true, None);
    public.public = true;
    assert!(refusal(&read, &[public]).contains("public"));
    assert!(refusal(&read, &[route("Orders.get", false, None)]).contains("to writes"));
    assert!(refusal(&write, &[route("Orders.get", true, None)]).contains("to tools"));
}

#[test]
fn the_list_holds_only_what_the_caller_may_use() {
    let catalogue = catalogue();
    let mut none = Vec::new();
    catalogue.list(|_| false, Era::Modern, &mut none);
    let none = String::from_utf8(none).expect("text");
    assert!(none.contains("Orders.cancel") && !none.contains("Orders.get"));
    assert!(none.contains("\"readOnlyHint\":false"));

    let mut all = Vec::new();
    catalogue.list(|_| true, Era::Modern, &mut all);
    let tools: serde_json::Value = serde_json::from_slice(&all).expect("JSON");
    assert_eq!(tools[0]["name"], "Orders.cancel");
    assert_eq!(tools[1]["annotations"]["readOnlyHint"], true);
    assert_eq!(tools[1]["outputSchema"]["type"], "array");

    // The 2025 revisions take only an object as the output.
    let mut legacy = Vec::new();
    catalogue.list(|_| true, Era::Legacy, &mut legacy);
    assert!(!String::from_utf8(legacy).expect("text").contains("outputSchema"));
}
