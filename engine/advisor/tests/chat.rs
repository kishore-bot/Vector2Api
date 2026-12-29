//! The assistant against a model that streams, on this computer.

#![cfg(unix)]

mod common;

use serde_json::{Value, json};
use v2_advisor::{Args, Talk, chat};
use v2_studio_format::Advise;

use crate::common::{App, KEY, ROUTE, Reply, serve, said};

/// A streamed answer of the `openai` form, one event for each part.
fn streamed(parts: &[&str]) -> Reply {
    let mut body = String::new();
    for part in parts {
        let event = json!({"choices": [{"delta": {"content": part}}]});
        body.push_str(&format!("data: {event}\n\n"));
    }
    let end = json!({"choices": [{"delta": {}, "finish_reason": "stop"}]});
    body.push_str(&format!("data: {end}\n\ndata: [DONE]\n\n"));
    (200, body, 0)
}

fn ask(app: &App, talk: &Talk) -> (Advise, Vec<String>) {
    let mut parts = Vec::new();
    let answer = chat(&app.args(), talk, &mut |part| parts.push(part.to_owned()));
    (answer, parts)
}

fn question(text: &str) -> Talk {
    Talk { key: Some(KEY.into()), question: text.into(), talk: Vec::new() }
}

#[test]
fn a_streamed_answer_comes_in_parts_and_text_stays_text() {
    let (url, seen) = serve(vec![streamed(&["Open ", "to all: <img src=x> ", "<script>x</script>\nend"])]);
    let app = App::events(&url, "");
    let (answer, parts) = ask(&app, &question("Which routes are open?"));
    assert_eq!(answer.error, None);
    assert_eq!(answer.answer, "Open to all: <img src=x> <script>x</script>\nend");
    assert!(parts.iter().filter(|part| !part.is_empty()).count() > 1, "{parts:?}");
    assert!(answer.status.used > 0, "a server that counts nothing is estimated");
    let body: Value = serde_json::from_str(&seen.lock().unwrap()[0].1).unwrap();
    assert_eq!(body["stream"], true);
    assert!(body.get("stream_options").is_none() && !body.to_string().contains(KEY));
    let [system, user] = body["messages"].as_array().unwrap().as_slice() else { panic!("{body}") };
    assert!(!system["content"].as_str().unwrap().contains(ROUTE));
    let user = user["content"].as_str().unwrap();
    assert!(user.ends_with("Question: Which routes are open?") && user.contains(ROUTE), "{user}");
}

#[test]
fn a_server_that_does_not_stream_answers_in_one_part() {
    let (url, _) = serve(vec![said("openai", "plain")]);
    let app = App::new("openai", &url, "");
    let (answer, _) = ask(&app, &question("hi"));
    assert_eq!((answer.error, answer.answer.as_str(), answer.status.used), (None, "plain", 120));
}

#[test]
fn the_limit_is_reached_in_the_middle_of_a_talk() {
    let (url, seen) = serve(vec![said("openai", "first")]);
    let app = App::new("openai", &url, "day_limit = 5500\nmax_answer = 4000\n");
    assert_eq!(ask(&app, &question("one")).0.error, None);
    std::fs::write(app.path().join(".vector/advisor/usage.lock"), "").unwrap();
    let mut talk = question(&"two ".repeat(900));
    talk.talk = vec![("user".into(), "one".into()), ("assistant".into(), "first".into())];
    let (answer, parts) = ask(&app, &talk);
    assert!(answer.error.expect("an error").contains("limit of the day"));
    assert!(parts.is_empty() && seen.lock().unwrap().len() == 1);
}

#[test]
fn a_stream_that_breaks_off_is_an_error_and_is_counted() {
    let cut = format!("data: {}\n\n", json!({"choices": [{"delta": {"content": "half"}}]}));
    let (url, _) = serve(vec![(200, cut, 0)]);
    let app = App::events(&url, "");
    let (answer, _) = ask(&app, &question("hi"));
    assert!(answer.error.expect("an error").contains("before its end"));
    assert!(answer.answer == "half" && app.used() >= 4000);
}

#[test]
fn show_and_no_ai_send_nothing() {
    let (url, seen) = serve(Vec::new());
    let app = App::new("openai", &url, "");
    let shown = chat(&Args { show: true, ..app.args() }, &question("why?"), &mut |_| {});
    assert!(shown.sent.expect("the text").contains("Question: why?"));
    std::fs::write(app.path().join("vector.toml"), "").unwrap();
    let (answer, _) = ask(&app, &question("hi"));
    assert!(answer.error.expect("an error").contains("no AI is connected"));
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn a_change_in_a_talk_is_not_in_the_text_and_not_tried() {
    let block = json!({"title": "t", "edits": [{"file": "app.py", "find": "x = 1", "replace": "x = 'FIXED'"}]});
    let (url, _) = serve(vec![streamed(&["Do this:\n``", "`change\n", &block.to_string(), "\n```\nDone."])]);
    let app = App::events(&url, "files = [\"*.py\"]\n");
    let (answer, parts) = ask(&app, &question("fix it"));
    assert_eq!((answer.error, answer.changes.len()), (None, 1), "{:?}", answer.notes);
    assert_eq!(answer.answer, "Do this:\nDone.");
    assert!(!parts.concat().contains("FIXED") && !answer.changes[0].checked);
    assert_eq!(std::fs::read_to_string(app.path().join("app.py")).unwrap(), "x = 1\n");
}

#[test]
fn the_other_forms_stream_too() {
    let anthropic = [
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 100}}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "one "}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "two"}}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 20}}),
        json!({"type": "message_stop"}),
    ];
    let part = |text: &str, stop: Option<&str>| {
        json!({"candidates": [{"content": {"parts": [{"text": text}]}, "finishReason": stop}],
               "usageMetadata": {"promptTokenCount": 100, "candidatesTokenCount": 20}})
    };
    let gemini = [part("one ", None), part("two", Some("STOP"))];
    for (provider, events) in [("anthropic", &anthropic[..]), ("gemini", &gemini[..])] {
        let body = events.iter().map(|event| format!("data: {event}\n\n")).collect();
        let (url, _) = serve(vec![(200, body, 0)]);
        let app = App::new(provider, &url, "");
        let (answer, parts) = ask(&app, &question("hi"));
        assert_eq!((answer.error, answer.answer.as_str()), (None, "one two"), "{provider}");
        assert_eq!(answer.status.used, 120, "{provider}");
        assert!(parts.iter().filter(|part| !part.is_empty()).count() > 1, "{parts:?}");
    }
}
