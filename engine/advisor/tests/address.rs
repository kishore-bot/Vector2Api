//! A key of the editor goes only to the address it was stored for.

#![cfg(unix)]

mod common;

use v2_advisor::{Talk, advise, chat};
use v2_studio_format::Advise;

use crate::common::{App, KEY, good, said, serve};

/// The editor hands over the key and, on a line of its own, its address.
fn handed(address: &str) -> Option<String> {
    Some(format!("{KEY}\n{address}"))
}

fn refused(answer: &Advise, host: &str) {
    let error = answer.error.clone().unwrap_or_default();
    let want = format!("The address of the AI in vector.toml has changed to {host}. Connect it again if you trust it.");
    assert_eq!(error, want);
    assert!(!serde_json::to_string(answer).unwrap().contains(KEY));
}

#[test]
fn a_key_for_another_address_is_not_sent() {
    let (url, seen) = serve(vec![said("openai", &good(serde_json::json!([])))]);
    let host = url.split('/').nth(2).unwrap();
    let app = App::new("openai", &url, "");
    refused(&advise(&app.args(), handed("https://api.openai.com/v1")), host);
    let talk = Talk { key: handed("https://api.openai.com/v1"), question: "hi".into(), talk: Vec::new() };
    refused(&chat(&app.args(), &talk, &mut |_| {}), host);
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn a_key_for_this_address_is_sent() {
    let (url, seen) = serve(vec![said("openai", &good(serde_json::json!([])))]);
    let app = App::new("openai", &url, "");
    let answer = advise(&app.args(), handed(&url));
    assert_eq!(answer.error, None);
    assert_eq!(serde_json::to_value(&answer.status).unwrap()["address"], url.as_str());
    let head = seen.lock().unwrap()[0].0.clone();
    assert!(head.contains(&format!("Bearer {KEY}")), "{head}");
}
