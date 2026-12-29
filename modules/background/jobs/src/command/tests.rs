//! The words of `vector2 jobs`.

use super::{Listed, Order, json, parse};

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(String::from).collect()
}

#[test]
fn words_are_read() {
    assert_eq!(parse(&words("run --workers 2"), "dev"), Ok(Order::Run(Some(2))));
    assert_eq!(parse(&words("retry abc"), "dev"), Ok(Order::Retry("abc".into())));
    assert!(parse(&words("run --workers 0"), "dev").is_err());
    assert!(parse(&words("forget"), "dev").is_err());
}

#[test]
fn outside_dev_a_change_needs_confirm() {
    assert!(parse(&words("drop abc"), "release").is_err());
    assert!(parse(&words("drop abc --confirm abd"), "uat").is_err());
    assert_eq!(parse(&words("drop abc --confirm abc"), "release"), Ok(Order::Drop("abc".into())));
    assert_eq!(parse(&words("list"), "release"), Ok(Order::List(false)));
    assert_eq!(parse(&words("dead --json"), "dev"), Ok(Order::Dead(true)));
}

#[test]
fn a_stopped_saga_is_run_again_by_its_id() {
    assert_eq!(parse(&words("sagas"), "release"), Ok(Order::Sagas));
    assert!(parse(&words("sagas retry abc"), "release").is_err());
    assert_eq!(parse(&words("sagas retry abc --confirm abc"), "release"), Ok(Order::SagaRetry("abc".into())));
}

#[test]
fn json_holds_the_class_of_an_error_and_no_text_of_it() {
    let (id, name, error) = ("a".to_owned(), "Orders.send".to_owned(), Some("ValueError".to_owned()));
    let job = Listed { id, name, state: "dead", tries: 3, left: 0, next: None, error };
    let text = json(&[job]);
    assert!(text.contains("\"error\":\"ValueError\"") && text.contains("\"next\":null"), "{text}");
    assert!(!text.contains("message") && !text.contains("input"));
}
