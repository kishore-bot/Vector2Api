//! `advise` from end to end, with a model that is a small server on this computer
//! and an engine that is a shell script. No key of a real service is used.

#![cfg(unix)]

mod common;

use serde_json::{Value, json};
use v2_advisor::{Args, advise};

use crate::common::{App, KEY, ROUTE, good, said, serve};

#[test]
fn each_provider_is_asked_and_read() {
    for (provider, header, path) in [
        ("openai", "authorization: bearer ", "/v1/chat/completions"),
        ("anthropic", "x-api-key: ", "/v1/messages"),
        ("gemini", "x-goog-api-key: ", "/v1/models/test-model:generateContent"),
    ] {
        let (url, seen) = serve(vec![said(provider, &good(json!([])))]);
        let app = App::new(provider, &url, "");
        let answer = app.ask();
        assert_eq!(answer.error, None, "{provider}");
        assert_eq!((answer.summary.as_str(), answer.problems[0].why.as_str()), ("one problem", "because"));
        assert_eq!((answer.status.used, app.used()), (120, 120));
        let seen = seen.lock().unwrap();
        let (head, body) = &seen[0];
        assert!(head.starts_with(&format!("POST {path} ")), "{head}");
        assert!(head.to_ascii_lowercase().contains(&format!("{header}{KEY}")), "{head}");
        assert!(!body.contains(KEY) && !body.contains("row-value-4711"), "{body}");
        assert!(body.contains("KeyError"), "{body}");
        if provider == "anthropic" {
            let body: Value = serde_json::from_str(body).unwrap();
            assert_eq!(body["output_config"]["format"]["type"], "json_schema", "{body}");
        }
        if provider == "openai" {
            let body: Value = serde_json::from_str(body).unwrap();
            assert!(body["max_tokens"].is_u64() && body["stream"] == false, "{body}");
            assert!(body.get("response_format").is_none() && body.get("max_completion_tokens").is_none());
        }
    }
}

#[test]
fn effort_reaches_gemini_in_its_own_words() {
    for (more, level) in [("", Value::Null), ("effort = \"low\"\n", json!("LOW")), ("effort = \"none\"\n", json!("MINIMAL"))] {
        let (url, seen) = serve(vec![said("gemini", &good(json!([])))]);
        let app = App::new("gemini", &url, more);
        assert_eq!(app.ask().error, None);
        let body: Value = serde_json::from_str(&seen.lock().unwrap()[0].1).unwrap();
        assert_eq!(body["generationConfig"]["thinkingConfig"]["thinkingLevel"], level, "{body}");
    }
}

#[test]
fn the_same_question_is_answered_from_the_store() {
    let (url, seen) = serve(vec![said("openai", &good(json!([])))]);
    let app = App::new("openai", &url, "");
    assert_eq!(app.ask().error, None);
    let again = app.ask();
    assert_eq!((again.error, again.summary.as_str()), (None, "one problem"));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn a_text_of_the_app_stays_data() {
    let (url, seen) = serve(vec![said("openai", &good(json!([])))]);
    let app = App::new("openai", &url, "");
    std::fs::write(app.path().join("secrets.toml"), "[dev]\n").unwrap();
    assert_eq!(app.ask().error, None);
    let body: Value = serde_json::from_str(&seen.lock().unwrap()[0].1).unwrap();
    let [system, user] = body["messages"].as_array().unwrap().as_slice() else { panic!("{body}") };
    assert!(!system["content"].as_str().unwrap().contains(ROUTE));
    let data: Value = serde_json::from_str(user["content"].as_str().unwrap()).expect("one JSON value");
    assert_eq!(data["routes"][0]["path"], ROUTE);
    assert_eq!(data["files"], json!([]), "no file is sent without `files`");
}

#[test]
fn show_prints_the_text_and_sends_nothing() {
    let (url, seen) = serve(Vec::new());
    let app = App::new("openai", &url, "files = [\"*.py\"]\n");
    let shown = advise(&Args { show: true, ..app.args() }, None);
    let sent = shown.sent.expect("the text");
    assert!(sent.starts_with(&format!("POST {url}/chat/completions\n")) && sent.contains("app.py"), "{sent}");
    assert!(!sent.contains("row-value-4711") && !sent.to_ascii_lowercase().contains("authorization"));
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn refusals_say_what_to_do_and_cost_nothing() {
    for (replies, word, requests) in [
        (vec![(401, format!("bad key {KEY}"), 0)], "refused the key", 1),
        (vec![(429, "slow down".into(), 0), (429, "slow down".into(), 0)], "too many requests", 2),
    ] {
        let (url, seen) = serve(replies);
        let app = App::new("openai", &url, "");
        let error = app.ask().error.expect("an error");
        assert!(error.contains(word) && !error.contains(KEY), "{error}");
        assert_eq!((seen.lock().unwrap().len(), app.used()), (requests, 0));
    }
}

#[test]
fn a_busy_server_is_asked_once_more() {
    let (url, seen) = serve(vec![(503, "busy".into(), 0), said("openai", &good(json!([])))]);
    let app = App::new("openai", &url, "");
    assert_eq!(app.ask().error, None);
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[test]
fn a_bad_answer_is_an_error_and_is_counted() {
    for text in ["I think you should...", "{\"summary\": 1}"] {
        let (url, _) = serve(vec![said("openai", text)]);
        let app = App::new("openai", &url, "");
        let answer = app.ask();
        assert!(answer.error.expect("an error").contains("asked form"));
        assert!(answer.summary.is_empty() && answer.problems[0].ideas.is_empty());
        assert_eq!(app.used(), 120);
    }
}

#[test]
fn a_late_answer_is_not_asked_again_and_stays_counted() {
    let (url, seen) = serve(vec![(200, "{}".into(), 2500)]);
    let app = App::new("openai", &url, "");
    assert!(app.ask().error.expect("an error").contains("in time"));
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(app.used() >= 4000, "the most it could cost stays counted");
}

#[test]
fn the_limit_of_the_day_stops_before_anything_is_sent() {
    let (url, seen) = serve(Vec::new());
    let app = App::new("openai", &url, "day_limit = 100\n");
    assert!(app.ask().error.expect("an error").contains("limit of the day"));
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn release_never_asks() {
    let (url, seen) = serve(Vec::new());
    let app = App::new("openai", &url, "");
    let answer = advise(&Args { flavor: "release".into(), ..app.args() }, Some(KEY.into()));
    assert!(answer.error.expect("an error").contains("release"));
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn a_change_is_offered_unchecked_and_tried_only_when_asked() {
    let change = |replace: &str| json!([{"n": 1, "title": "t", "edits": [{"file": "app.py", "find": "x = 1", "replace": replace}]}]);
    for (replace, offered, passes) in [("x = 'FIXED'", 1, true), ("x = 2", 1, false), ("import os  # FIXED", 0, false)] {
        let (url, _) = serve(vec![said("openai", &good(change(replace)))]);
        let app = App::new("openai", &url, "files = [\"*.py\"]\n");
        let answer = app.ask();
        assert_eq!((answer.error.clone(), answer.changes.len()), (None, offered), "{replace}: {:?}", answer.notes);
        assert!(answer.changes.iter().all(|change| !change.checked));
        let tried = advise(&Args { check: Some(1), ..app.args() }, None);
        assert_eq!(tried.error.is_none(), passes, "{replace}: {:?}", tried.error);
        assert_eq!(tried.changes.iter().any(|change| change.checked), passes);
        assert_eq!(std::fs::read_to_string(app.path().join("app.py")).unwrap(), "x = 1\n", "never applied");
    }
}

#[test]
fn without_an_ai_the_engine_still_answers() {
    let app = App::new("openai", "http://127.0.0.1:1/v1", "");
    std::fs::write(app.path().join("vector.toml"), "").unwrap();
    let answer = advise(&app.args(), None);
    assert_eq!(answer.error, None);
    assert_eq!((answer.problems.len(), answer.status.configured), (2, false));
}
