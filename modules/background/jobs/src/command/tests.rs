//! The words of `vector2 jobs`.

use super::{Order, parse};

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
    assert_eq!(parse(&words("list"), "release"), Ok(Order::List));
}
