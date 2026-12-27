//! The maker of the cases of a route, and the reading of answers.

use serde_json::{Value, json};
use v2_testing::judge::{Kind, answer};
use v2_testing::maker::Plan;

/// As the engine writes the schema of `order: Order, page: int = 1`.
fn input() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["order"],"properties":{
        "page":{"type":"integer","minimum":1},
        "order":{"type":"object","additionalProperties":false,"required":["lines","mail"],"properties":{
            "mail":{"type":"string","format":"email","minLength":0,"maxLength":254},
            "note":{"anyOf":[{"type":"string","minLength":0,"maxLength":4096},{"type":"null"}]},
            "lines":{"type":"array","minItems":0,"maxItems":1000,"items":{
                "type":"object","additionalProperties":false,"required":["count"],"properties":{
                    "count":{"type":"integer","minimum":1,"maximum":9},
                    "price":{"type":"string","pattern":r"^-?[0-9]+(\.[0-9]+)?$"}}}}}}}})
}

fn made(plan: &Plan, number: usize) -> (String, Value) {
    let (kind, input) = plan.case(number).expect("a case");
    (kind, serde_json::from_slice(&input).expect("JSON"))
}

#[test]
fn the_first_case_fits_every_type_and_the_second_has_only_what_is_required() {
    let plan = Plan::new(input(), 3, "POST /orders");
    let (_, full) = made(&plan, 0);
    assert_eq!(full["order"]["mail"], "fuzz@example.test");
    let line = &full["order"]["lines"][0];
    assert!((1..=9).contains(&line["count"].as_i64().expect("a count")));
    assert!(line["price"].as_str().is_some_and(|text| text.parse::<f64>().is_ok()));
    assert!(full["order"]["note"].is_string());
    let (_, least) = made(&plan, 1);
    assert!(least.get("page").is_none() && least["order"].get("note").is_none());
    assert!(least["order"]["lines"][0].get("price").is_none());
}

#[test]
fn one_place_is_strange_in_each_case_also_deep_in_lists_and_optional_fields() {
    let plan = Plan::new(input(), 3, "POST /orders");
    let kinds: Vec<String> = (0..100).map(|number| made(&plan, number).0).collect();
    for wanted in [
        "above the maximum at order.lines[0].count",
        "above the maximum at order.lines",
        "a NUL at order.note",
        "left out at order.lines",
        "a wrong type at order.mail",
        "below the minimum at page",
    ] {
        assert!(kinds.iter().any(|kind| kind == wanted), "{wanted} is not in {kinds:?}");
    }
    let at = kinds.iter().position(|kind| kind == "above the maximum at order.lines").expect("there");
    assert_eq!(made(&plan, at).1["order"]["lines"].as_array().map(Vec::len), Some(1001));
    let at = kinds.iter().position(|kind| kind == "the maximum at order.lines").expect("there");
    let full = made(&plan, at).1;
    let lines = full["order"]["lines"].as_array().expect("a list");
    assert_eq!(lines.len(), 1000);
    assert!(lines.iter().all(|line| line["count"].as_i64().is_some_and(|count| (1..=9).contains(&count))));
}

#[test]
fn a_case_is_made_again_from_the_seed_the_route_and_the_number() {
    let one = Plan::new(input(), 9, "POST /orders");
    let again = Plan::new(input(), 9, "POST /orders");
    for number in [0, 7, 99, 5000] {
        assert_eq!(one.case(number), again.case(number), "{number}");
    }
    assert_ne!(one.case(5000), Plan::new(input(), 10, "POST /orders").case(5000));
}

#[test]
fn a_refusal_is_right_and_a_5xx_or_a_deadline_is_a_finding() {
    let body = r#"{"error":{"code":"E_VALIDATION"}}"#;
    for status in [400, 401, 403, 404, 409, 422, 429] {
        assert_eq!(answer(status, body, None), None);
    }
    let internal = answer(500, r#"{"code":"E_INTERNAL"}"#, None);
    assert_eq!(internal, Some(Kind::ServerError(500, "E_INTERNAL".to_owned())));
    assert_eq!(answer(504, r#"{"error":{"code":"E_DEADLINE"}}"#, None), Some(Kind::NoAnswer));
}

#[test]
fn an_answer_that_leaves_its_type_is_a_finding() {
    let output = json!({"type":"array","items":{"type":"object","additionalProperties":false,"required":["id"],
        "properties":{"id":{"type":"integer"},"tag":{"anyOf":[{"type":"string","maxLength":2},{"type":"null"}]}}}});
    assert_eq!(answer(200, r#"[{"id":1,"tag":null},{"id":2,"tag":"ab"}]"#, Some(&output)), None);
    for body in [r#"{"id":1}"#, r#"[{"id":"1"}]"#, r#"[{}]"#, r#"[{"id":1,"more":2}]"#, r#"[{"id":1,"tag":"abc"}]"#, "no"] {
        assert!(matches!(answer(200, body, Some(&output)), Some(Kind::WrongType(_))), "{body}");
    }
    assert_eq!(answer(204, "", Some(&output)), None);
}

#[test]
fn large_bytes_never_take_a_route_out_of_the_run() {
    let schema = json!({"type":"object","required":["file"],"properties":{
        "file":{"type":"string","contentEncoding":"base64url","maxLength":11_184_812}}});
    let plan = Plan::new(schema, 0, "POST /files");
    for number in 0..30 {
        assert!(plan.case(number).is_some(), "{number}");
    }
}

#[test]
fn a_default_limit_is_not_a_promise_about_an_answer() {
    let output = json!({"type":"array","maxItems":1000,"items":{"type":"string","maxLength":4096}});
    let long = json!(vec!["x".repeat(5000); 1001]).to_string();
    assert_eq!(answer(200, &long, Some(&output)), None);
}
