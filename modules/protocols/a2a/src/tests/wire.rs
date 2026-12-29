use serde_json::{Value, json};
use v2_jsonrpc::Id;

use crate::serve::speaks;
use crate::stream::{event, updates};
use crate::task::{Run, RunState, plausible_id};
use crate::wire::NO_TASK;

#[test]
fn only_version_1_0_is_spoken() {
    assert!(speaks(Some("1.0"), ""));
    assert!(speaks(Some("1.0.1"), ""));
    assert!(speaks(None, "a=1&A2A-Version=1.0"));
    for other in [None, Some(""), Some("0.3"), Some("1.1"), Some("1.00"), Some("2.0")] {
        assert!(!speaks(other, ""), "{other:?}");
    }
}

#[test]
fn an_error_of_the_protocol_has_its_reason() {
    let body: Value = serde_json::from_slice(&NO_TASK.body(Some(Id::kept("1")))).expect("json");
    assert_eq!(body["error"]["code"], -32001);
    assert_eq!(body["error"]["data"][0]["reason"], "TASK_NOT_FOUND");
    assert_eq!(body["error"]["data"][0]["domain"], "a2a-protocol.org");
}

#[test]
fn a_failed_run_does_not_tell_the_settings_it_hit() {
    let run = Run {
        id: "r1".into(),
        agent: "Help.ask".into(),
        state: RunState::Failed,
        text: "The agent reached its limit of rounds (max_rounds).".into(),
    };
    assert!(!run.task(true).to_string().contains("max_rounds"));
}

#[test]
fn a_finished_run_sends_its_answer_before_the_last_state() {
    let run = Run { id: "r1".into(), agent: "Help.ask".into(), state: RunState::Done, text: "Hi".into() };
    let events = updates(&run);
    assert_eq!(events[0]["artifactUpdate"]["artifact"]["parts"][0]["text"], "Hi");
    assert_eq!(events[1]["statusUpdate"]["status"]["state"], "TASK_STATE_COMPLETED");
    let sent = String::from_utf8(event("7", Ok(json!({"task": run.task(true)})))).expect("utf-8");
    assert!(sent.starts_with("data: {\"jsonrpc\":\"2.0\",\"id\":7,") && sent.ends_with("\n\n"));
    assert!(!plausible_id("") && !plausible_id("a b") && plausible_id("m1"));
}
