//! Written sample answers: unknown fields, unknown words and higher numbers.

use v2_studio_format::{Check, Explain, Head, Level, Role, Schema};

#[test]
fn a_reader_skips_fields_and_words_it_does_not_know() {
    let text = r#"{"format":1,"new":true,"problems":[{"level":"fatal","text":"x","more":1}]}"#;
    let check: Check = serde_json::from_str(text).expect("check");
    assert_eq!(check.problems[0].level, Level::Unknown);
    let text =
        r#"{"format":1,"units":[{"id":"a.B","role":"gateway","at":{"file":"a.py","line":1}}]}"#;
    let explain: Explain = serde_json::from_str(text).expect("explain");
    assert_eq!(explain.units[0].role, Role::Unknown);
    let schema: Schema = serde_json::from_str(r#"{"kind":"money","x":1}"#).expect("schema");
    assert!(matches!(schema, Schema::Unknown));
}

#[test]
fn the_number_is_read_before_the_rest() {
    let head: Head = serde_json::from_str(r#"{"format":9,"problems":"other"}"#).expect("head");
    assert_eq!(head.format, 9);
}

#[test]
fn a_nested_schema_is_read() {
    let text =
        r#"{"kind":"list","item":{"kind":"nullable","of":{"kind":"choice","values":["a",2]}}}"#;
    let schema: Schema = serde_json::from_str(text).expect("schema");
    let Schema::List { item, .. } = schema else {
        panic!("not a list")
    };
    assert!(matches!(*item, Schema::Nullable { .. }));
}
