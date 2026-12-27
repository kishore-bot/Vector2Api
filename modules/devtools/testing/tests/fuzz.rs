use serde_json::{Value, json};

use v2_testing::fuzz::cases;

#[test]
fn bounds_and_text_cases_are_stable_and_replayable() {
    let schema = json!({"type":"object","properties":{
        "quantity":{"type":"integer","minimum":1,"maximum":5},
        "label":{"type":"string","minLength":1,"maxLength":5}
    }});
    let samples = cases(&schema, 17, None).expect("fixture");
    assert_eq!(samples, cases(&schema, 17, None).expect("second fixture"));
    assert_eq!(samples.len(), 10);
    let input = |at: usize| serde_json::from_slice::<Value>(&samples[at].input).expect("case");
    assert_eq!(input(0)["quantity"], 1);
    assert_eq!(input(1)["quantity"], 5);
    assert_eq!(input(2)["quantity"], 0);
    assert_eq!(input(3)["quantity"], 6);
    assert_eq!(input(4), json!({}));
    assert_eq!(input(5)["label"], "\0");
    assert_eq!(input(6)["label"].as_str().expect("text").len(), 4096);
    assert_eq!(input(7)["label"], "\u{00e9}\u{0301}\u{1f600}\u{4e2d}");
    assert!(input(8)["quantity"].is_string());
    assert_eq!(cases(&schema, 17, Some(9)).expect("replay"), [samples.into_iter().last().expect("seeded")]);
}

#[test]
fn large_unknown_and_recursive_fixtures_are_refused() {
    for schema in [
        json!({"type":"string","maxLength": 4097}),
        json!({"type":"network"}),
        json!({"$ref":"#"}),
        json!({"type":"array","maxItems": 65,"items":{"type":"boolean"}}),
    ] {
        assert!(cases(&schema, 0, None).is_err());
    }
    let mut nested = json!({"type":"boolean"});
    for _ in 0..12 {
        nested = json!({"type":"object","properties":{"more":nested}});
    }
    assert!(cases(&nested, 0, None).is_err());
}

#[test]
fn integer_limits_do_not_overflow() {
    let schema = json!({"type":"integer"});
    for at in [2, 3] {
        let one = cases(&schema, 0, Some(at)).expect("boundary");
        assert_eq!(one[0].input, b"null");
    }
}

#[test]
fn tuple_defaults_are_bounded_and_an_overlong_tuple_has_a_neutral_extra_item() {
    let item = json!({"type":"boolean"});
    let too_long = json!({"type":"array","prefixItems": vec![item.clone(); 65]});
    assert!(cases(&too_long, 0, Some(0)).is_err());

    let tuple = json!({"type":"array","prefixItems":[item, {"type":"string"}]});
    let short = cases(&tuple, 0, Some(2)).expect("under the tuple length");
    assert_eq!(short[0].input, b"[false]");
    let extra = cases(&tuple, 0, Some(3)).expect("over the tuple length");
    assert_eq!(extra[0].input, br#"[false,"aaaaaaaaaaaaaaaaa",null]"#);
}
