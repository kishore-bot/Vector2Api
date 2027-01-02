//! Unit tests of the pure parts of the gateway. Written to compile only; not run
//! until the owner says so. No test calls a real provider.

use std::sync::Arc;

use serde_json::json;

use crate::kind::Kind;
use crate::plan::{Answered, Call, Item, Plan, Role};
use crate::profile::{Limits, Profile, base_address};
use crate::provider::{self, stream::Parser, sse::Lines, Event, Usage};
use crate::quota::{Key, Ledger};
use crate::redact::{Redaction, Restorer};
use crate::secret::Secret;
use crate::speech::Speech;
use crate::streams::{MAX_STREAMS, Streams};
use crate::upstream::Upstreams;

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect()
}

fn base_pairs() -> Vec<(&'static str, &'static str)> {
    vec![
        ("provider", "openai"),
        ("model", "model-a"),
        ("api_key", "sk-test-value"),
        ("max_input", "1000"),
        ("max_output", "100"),
        ("tokens", "5000"),
    ]
}

#[test]
fn profile_accepts_the_base_keys() {
    let items = pairs(&base_pairs());
    assert!(Profile::parse("", &items).is_ok());
}

#[test]
fn profile_refuses_a_later_key_with_its_reason() {
    let mut list = base_pairs();
    list.push(("budget_warning", "80"));
    let items = pairs(&list);
    let error = Profile::parse("", &items).err().expect("later key");
    assert!(error.contains("budget_warning"));
}

#[test]
fn profile_refuses_unknown_key() {
    let mut list = base_pairs();
    list.push(("no_such_key", "1"));
    let items = pairs(&list);
    assert!(Profile::parse("", &items).is_err());
}

#[test]
fn profile_tokens_must_cover_input_and_output() {
    let mut list = base_pairs();
    list.retain(|(k, _)| *k != "tokens");
    list.push(("tokens", "10"));
    let items = pairs(&list);
    assert!(Profile::parse("", &items).is_err());
}

#[test]
fn profile_redact_needs_a_long_key() {
    let mut list = base_pairs();
    list.push(("redact", "email"));
    list.push(("redact_key", "short"));
    let items = pairs(&list);
    assert!(Profile::parse("", &items).is_err());
}

#[test]
fn kind_names_parse_only_known_providers() {
    assert_eq!(Kind::parse("openai"), Some(Kind::OpenAi));
    assert_eq!(Kind::parse("anthropic"), Some(Kind::Anthropic));
    assert_eq!(Kind::parse("gemini"), Some(Kind::Gemini));
    assert_eq!(Kind::parse("other"), None);
}

#[test]
fn plan_refuses_empty_and_accepts_one_message() {
    let empty = Plan::default();
    assert!(empty.check().is_err());

    let plan = Plan {
        items: vec![Item::Text { role: Role::User, text: "hi".into(), cache: false }],
        ..Plan::default()
    };
    assert!(plan.check().is_ok());
}

#[test]
fn plan_refuses_arguments_that_are_not_json() {
    let plan = Plan {
        items: vec![Item::Calls(vec![crate::plan::Call {
            id: "call-1".into(),
            name: "lookup".into(),
            arguments: "{not json".into(),
        }])],
        ..Plan::default()
    };
    assert!(plan.check().is_err());
}

#[test]
fn redaction_replaces_an_email_and_restores_it() {
    let key = Secret::text("0123456789abcdef0123456789abcdef");
    let mut redaction = Redaction::new(true, false, Some(&key), "tenant-a")
        .expect("valid key")
        .expect("on");
    let redacted = redaction.redact("write to someone@example.com today").expect("redact");
    assert!(!redacted.contains("someone@example.com"));
    assert!(redacted.contains("[EMAIL_"));
    assert_eq!(redaction.restore(&redacted), "write to someone@example.com today");
}

#[test]
fn restorer_holds_back_a_split_placeholder() {
    let key = Secret::text("0123456789abcdef0123456789abcdef");
    let mut redaction = Redaction::new(true, false, Some(&key), "tenant-a")
        .expect("valid key")
        .expect("on");
    let redacted = redaction.redact("mail someone@example.com").expect("redact");
    let (head, tail) = redacted.split_at(redacted.len() - 6);

    let mut restorer = Restorer::default();
    let first = restorer.push(&redaction, head);
    let second = restorer.push(&redaction, tail);
    let last = restorer.end(&redaction);
    let all = format!("{first}{second}{last}");
    assert_eq!(all, "mail someone@example.com");
}

#[test]
fn sse_returns_data_payloads_only() {
    let mut lines = Lines::default();
    let payloads = lines.feed(b"event: x\ndata: {\"a\":1}\n\ndata: [DONE]\n").expect("feed");
    assert_eq!(payloads, vec!["{\"a\":1}".to_string(), "[DONE]".to_string()]);
}

#[test]
fn openai_read_takes_text_usage_and_stop() {
    let body = json!({
        "choices": [{"message": {"content": "hello"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 7, "completion_tokens": 3,
                  "prompt_tokens_details": {"cached_tokens": 2}}
    });
    let bytes = serde_json::to_vec(&body).expect("json");
    let reply = provider::read_chat(Kind::OpenAi, &bytes).expect("read");
    assert_eq!(reply.text, "hello");
    assert_eq!(reply.stop, "stop");
    assert_eq!(reply.usage.input, 7);
    assert_eq!(reply.usage.output, 3);
    assert_eq!(reply.usage.cached, 2);
}

#[test]
fn openai_stream_ends_on_done_and_reports_text() {
    let mut parser = Parser::new(Kind::OpenAi);
    let mut out: Vec<Event> = Vec::new();
    let text = json!({"choices": [{"delta": {"content": "hi"}}]}).to_string();
    let more = parser.feed(&text, &mut out).expect("text");
    assert!(!more);
    assert!(matches!(out.first(), Some(Event::Text(t)) if t == "hi"));
    let done = parser.feed("[DONE]", &mut out).expect("done");
    assert!(done);
}

#[test]
fn status_codes_map_to_retry_and_refusal() {
    let (_, retry) = provider::status_error(429);
    assert!(retry);
    let (_, retry) = provider::status_error(503);
    assert!(retry);
    let (_, retry) = provider::status_error(401);
    assert!(!retry);
}

#[test]
fn path_segment_escapes_slashes() {
    assert_eq!(provider::path_segment("a/b c"), "a%2Fb%20c");
}

#[test]
fn quota_refuses_the_second_request_over_a_per_minute_limit() {
    let ledger = Arc::new(Ledger::default());
    let limits = Limits { per_minute: 1, tokens: 1_000_000, parallel: 10, daily_cost: u64::MAX, monthly_cost: u64::MAX };
    let first = ledger.admit(vec![Key::Job], "", limits, 10, 0);
    assert!(first.is_ok());
    let second = ledger.admit(vec![Key::Job], "", limits, 10, 0);
    assert!(second.is_err());
}

#[test]
fn heavy_use_of_one_profile_does_not_close_another_but_money_is_one_budget() {
    let ledger = Arc::new(Ledger::default());
    let big = Limits { per_minute: 5, tokens: 1000, parallel: 5, daily_cost: 100, monthly_cost: 1000 };
    let small = Limits { per_minute: 1, tokens: 100, parallel: 1, ..big };
    let held = ledger.admit(vec![Key::Job], "big", big, 900, 60).expect("the big one");
    let other = ledger.admit(vec![Key::Job], "small", small, 100, 10).expect("the small one has its own numbers");
    assert!(ledger.admit(vec![Key::Job], "small", small, 1, 0).is_err(), "its own limits hold");
    assert!(ledger.admit(vec![Key::Job], "big", big, 101, 0).is_err(), "and those of the big one");
    // 70 of 100 are held by both together.
    assert!(ledger.admit(vec![Key::Job], "big", big, 1, 31).is_err());
    assert!(ledger.admit(vec![Key::Job], "big", big, 1, 30).is_ok());
    other.settle(100, 10);
    held.settle(900, 60);
    assert!(ledger.admit(vec![Key::Job], "third", big, 1, 31).is_err(), "what is spent counts for every profile");
}

#[test]
fn breaker_opens_after_repeated_failures() {
    let upstreams = Arc::new(Upstreams::default());
    for _ in 0..5 {
        let probe = upstreams.enter(Kind::OpenAi, "http://127.0.0.1:9").expect("enter");
        probe.failure();
    }
    assert!(upstreams.enter(Kind::OpenAi, "http://127.0.0.1:9").is_err());
}

#[test]
fn settings_profiles_are_found_by_name() {
    let profile = Profile::parse("", &pairs(&base_pairs())).expect("profile");
    let settings = crate::settings::GatewaySettings::from_profiles(vec![("main".to_string(), profile)]);
    assert!(settings.profile("main").is_some());
    assert!(settings.profile("other").is_none());
}

#[test]
fn a_stream_restores_over_its_pieces_and_keeps_usage_and_stop() {
    let key = Secret::text("0123456789abcdef0123456789abcdef");
    let mut redaction = Redaction::new(true, false, Some(&key), "tenant-a").expect("valid key").expect("on");
    let sent = redaction.redact("someone@example.com").expect("redact");
    let (first, rest) = sent.split_at(4);
    let mut speech = Speech::new(Some(redaction));
    speech.queue.push_back(Event::Text(first.to_owned()));
    // The start of a placeholder is held back.
    assert_eq!(speech.next(), None);
    speech.queue.push_back(Event::Text(rest.to_owned()));
    speech.queue.push_back(Event::Usage(Usage { input: 7, output: 3, ..Usage::default() }));
    speech.queue.push_back(Event::Stop("stop".into()));
    assert_eq!(speech.next().as_deref(), Some("someone@example.com"));
    assert_eq!(speech.next(), None);
    assert_eq!((speech.usage.output, speech.stop.as_deref()), (3, Some("stop")));
    assert_eq!(speech.tail(), "");
}

#[test]
fn a_stream_that_ends_gives_its_place_back() {
    let streams = Arc::new(Streams::default());
    let mut held: Vec<_> = (0..MAX_STREAMS).filter_map(|_| streams.place().ok()).collect();
    assert_eq!(held.len(), MAX_STREAMS);
    assert!(streams.place().is_err());
    held.pop();
    assert!(streams.place().is_ok());
}

#[test]
fn hidden_values_go_back_into_the_strings_of_tool_arguments() {
    let restore = |text: &str| text.replace("[P]", "a \"b\" \\c");
    let arguments = r#"{"[P]": "[P]", "n": 12345678901234567890123, "list": ["to [P]", "\u00e9"]}"#;
    let restored = crate::restore::in_strings(arguments, restore).expect("changed");
    assert_eq!(
        restored,
        r#"{"[P]": "a \"b\" \\c", "n": 12345678901234567890123, "list": ["to a \"b\" \\c", "\u00e9"]}"#
    );
    assert!(serde_json::from_str::<serde_json::Value>(&restored).is_ok());
    assert_eq!(crate::restore::in_strings("{\"to\": \"[P]\"", restore), None);
    assert_eq!(crate::restore::in_strings(r#"{"to": "nobody"}"#, restore), None);
}

#[test]
fn a_placeholder_means_the_same_value_in_every_call() {
    let key = Secret::text("0123456789abcdef0123456789abcdef");
    let call = || Redaction::new(true, false, Some(&key), "tenant-a").expect("valid key").expect("on");
    let (mut first, mut second) = (call(), call());
    let sent = first.redact("to someone@example.com").expect("redact");
    // A later request of the run holds the history in another order.
    let later = second.redact("other@example.com, then someone@example.com").expect("redact");
    assert!(later.ends_with(sent.trim_start_matches("to ")));
    let arguments = format!(r#"{{"to": "{}"}}"#, sent.trim_start_matches("to "));
    let restored = crate::restore::in_strings(&arguments, |text| second.restore(text));
    assert_eq!(restored.as_deref(), Some(r#"{"to": "someone@example.com"}"#));
}

#[test]
fn an_escape_before_a_value_is_no_part_of_it() {
    let key = Secret::text("0123456789abcdef0123456789abcdef");
    let mut redaction = Redaction::new(true, true, Some(&key), "tenant-a").expect("valid key").expect("on");
    let alone = redaction.redact("alice@example.com").expect("redact");
    let result = r#"{"a": "Contact:\nalice@example.com", "b": "\u00e9alice@example.com", "c": "\t+49 30 1234567"}"#;
    let sent = redaction.redact(result).expect("redact");
    assert!(sent.contains(&format!("\\n{alone}")) && sent.contains(&format!("\\u00e9{alone}")), "{sent}");
    assert!(sent.contains("\\t[PHONE_"), "{sent}");
    assert_eq!(redaction.restore(&sent), result);
    let arguments = format!(r#"{{"to": "{alone}"}}"#);
    let restored = crate::restore::in_strings(&arguments, |text| redaction.restore(text));
    assert_eq!(restored.as_deref(), Some(r#"{"to": "alice@example.com"}"#));
    // Two backslashes are one backslash of the text, so the letter is of the value.
    let typed = redaction.redact(r"\\nina@example.com").expect("redact");
    assert_eq!(redaction.restore(&typed), r"\\nina@example.com");
    assert!(typed.starts_with(r"\\[EMAIL_"), "{typed}");
}

fn said(role: Role, text: &str) -> Item {
    Item::Text { role, text: text.into(), cache: false }
}

fn called(id: &str) -> Item {
    Item::Calls(vec![Call { id: id.into(), name: "lookup".into(), arguments: "{}".into() }])
}

fn answered(id: &str) -> Item {
    Item::Results(vec![Answered { id: id.into(), name: "lookup".into(), text: "found".into() }])
}

/// The second question of a user, after an answer that used a tool.
fn second_question() -> Plan {
    let items = vec![
        said(Role::User, "first"),
        said(Role::Assistant, "I look."),
        called("c1"),
        answered("c1"),
        said(Role::Assistant, "Found."),
        said(Role::User, "second"),
    ];
    Plan { items, ..Plan::default() }
}

#[test]
fn a_message_may_follow_a_tool_turn() {
    assert!(second_question().check().is_ok());
}

#[test]
fn every_call_has_its_result_before_the_next_message() {
    let plan = |items: Vec<Item>| Plan { items, ..Plan::default() }.check();
    let user = || said(Role::User, "go");
    assert!(plan(vec![user(), called("c1"), answered("c1")]).is_ok());
    assert!(plan(vec![user(), called("c1")]).is_err(), "no result");
    assert!(plan(vec![user(), called("c1"), user(), answered("c1")]).is_err(), "a message between");
    assert!(plan(vec![user(), answered("c1")]).is_err(), "no call");
    assert!(plan(vec![user(), called("c1"), answered("c2")]).is_err(), "another call");
    assert!(plan(vec![user(), called("c1"), answered("c1"), answered("c1")]).is_err(), "answered twice");
}

#[test]
fn every_provider_gets_the_conversation_in_its_order() {
    for (name, list) in [("openai", "messages"), ("anthropic", "messages"), ("gemini", "contents")] {
        let mut keys = base_pairs();
        keys[0].1 = name;
        let profile = Profile::parse("", &pairs(&keys)).expect("a good profile");
        let built = provider::build_chat(&profile.chat.endpoint(), &second_question(), 100, false).expect("built");
        let body: serde_json::Value = serde_json::from_slice(&built.body).expect("JSON");
        let sent = body[list].as_array().expect("a list");
        // The text beside the call and the call are one turn, for every provider.
        assert_eq!(sent.len(), 5, "{name}");
        assert!(sent[4].to_string().contains("second"), "{name}");
        assert!(sent[1].to_string().contains("I look.") && sent[1].to_string().contains("lookup"), "{name}");
        assert!(sent[2].to_string().contains("found"), "{name}");
    }
}

#[test]
fn a_system_text_that_is_to_be_cached_says_so_to_anthropic() {
    let mut keys = base_pairs();
    keys[0].1 = "anthropic";
    let profile = Profile::parse("", &pairs(&keys)).expect("a good profile");
    let system = |cache| Plan {
        items: vec![
            Item::Text { role: Role::System, text: "the rules".into(), cache },
            Item::Text { role: Role::System, text: "of today".into(), cache: false },
            Item::Text { role: Role::User, text: "hi".into(), cache: false },
        ],
        ..Plan::default()
    };
    let sent = |cache| {
        let built = provider::build_chat(&profile.chat.endpoint(), &system(cache), 100, false).expect("built");
        serde_json::from_slice::<serde_json::Value>(&built.body).expect("JSON")["system"].clone()
    };
    assert_eq!(sent(false), serde_json::json!("the rules\nof today"));
    assert_eq!(sent(true), serde_json::json!([
        {"type": "text", "text": "the rules", "cache_control": {"type": "ephemeral"}},
        {"type": "text", "text": "of today"},
    ]));
}

#[test]
fn a_phone_number_with_an_area_code_in_brackets_is_hidden_whole() {
    let key = Secret::text("0123456789abcdef0123456789abcdef");
    let mut redaction = Redaction::new(false, true, Some(&key), "acme").expect("state").expect("on");
    for number in ["(555) 123-4567", "+1 (555) 123-4567", "+44(20) 7946 0958", "555.123.4567"] {
        let hidden = redaction.redact(&format!("call {number} now")).expect("redacted");
        assert!(hidden.starts_with("call [PHONE_") && hidden.ends_with("] now"), "{number}: {hidden}");
        assert_eq!(redaction.restore(&hidden), format!("call {number} now"));
    }
}

#[test]
fn a_model_on_this_computer_may_be_named_by_its_ipv6_address() {
    for good in ["http://[::1]:8000/v1", "http://[::1]", "http://127.0.0.1:8000"] {
        assert!(base_address(Kind::OpenAi, good).is_ok(), "{good}");
    }
    for bad in ["http://[::2]:8000", "http://[::1].example.com", "http://[::1]example.com"] {
        assert!(base_address(Kind::OpenAi, bad).is_err(), "{bad}");
    }
}

#[test]
fn a_phone_number_with_a_slash_is_hidden() {
    let key = Secret::text("0123456789abcdef0123456789abcdef");
    let mut redaction = Redaction::new(false, true, Some(&key), "tenant-a").expect("valid key").expect("on");
    for text in ["call 030/123456 now", "call 0170/1234567 now", "call +49 30/1234567 now"] {
        let redacted = redaction.redact(text).expect("redact");
        assert!(redacted.starts_with("call [PHONE_") && redacted.ends_with("] now"), "{redacted}");
        assert_eq!(redaction.restore(&redacted), text);
    }
}
