//! The grant, the task and the hooks.

use std::fs;
use std::path::PathBuf;

use serde_json::json;
use v2_devtools_core::task::{self, Task};

use crate::setup::{Step, step};
use crate::{hook, person, store};

/// A folder of this test only, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("v2-guard-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_grant_works_once_and_for_its_change_only() {
    let at = Folder::new("once");
    store::add(&at.0, "aaa", 1000).expect("add");
    assert!(!store::spend(&at.0, "bbb", 1001).expect("another diff"));
    assert!(store::spend(&at.0, "aaa", 1001).expect("first use"));
    assert!(!store::spend(&at.0, "aaa", 1002).expect("second use"));
    store::add(&at.0, "aaa", 1000).expect("add");
    assert!(!store::spend(&at.0, "aaa", 1000 + store::SECONDS).expect("too late"));
}

#[test]
fn without_a_terminal_nothing_is_approved() {
    assert!(person::confirmed(true, "APPROVE\n"));
    assert!(!person::confirmed(false, "APPROVE\n"));
    assert!(!person::confirmed(true, "approve\n"));
    assert!(!person::confirmed(true, "APPROVE"));
}

#[test]
fn a_damaged_or_open_state_file_is_refused() {
    let at = Folder::new("damaged");
    store::add(&at.0, "aaa", 1000).expect("add");
    fs::write(at.0.join("grants.json"), b"{\"grants\": 1}").expect("damage");
    assert!(store::spend(&at.0, "aaa", 1001).is_err());
    fs::write(at.0.join("grants.json"), b"{\"grants\":[{\"digest\":\"aaa\",\"expires\":99999999}]}")
        .expect("a forged time");
    assert!(!store::spend(&at.0, "aaa", 1001).expect("too far ahead"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let open = fs::Permissions::from_mode(0o644);
        fs::set_permissions(at.0.join("grants.json"), open).expect("mode");
        assert!(store::spend(&at.0, "aaa", 1001).is_err());
    }
}

#[test]
fn one_task_at_a_time() {
    let at = Folder::new("task");
    let one = Task { name: "a".into(), allow: vec!["features/a".into()], base: "c".into() };
    store::start(&at.0, &one).expect("start");
    assert!(store::start(&at.0, &one).is_err());
    assert_eq!(task::current(&at.0).expect("read"), Some(one));
    store::end(&at.0).expect("end");
    assert!(store::end(&at.0).is_err());
}

#[test]
fn the_hook_refuses_what_only_a_person_does() {
    let bash = |command: &str| json!({ "tool_name": "Bash", "tool_input": { "command": command } });
    assert!(hook::denied(&bash("vector2 guard  'grant'")).is_some());
    assert!(hook::denied(&bash("cat ~/.local/state/vector2/guard/x/grants.json")).is_some());
    assert!(hook::denied(&bash(r"type %USERPROFILE%\.local\state\vector2\guard\x\grants.json")).is_some());
    assert!(hook::denied(&bash(r"vector2 gu\ard gr\ant")).is_some());
    assert!(hook::denied(&bash("vector2 guard check")).is_none());
    let text = json!({ "tool_input": { "file_path": "README.md", "content": "run guard grant" } });
    assert!(hook::denied(&text).is_none());
    assert!(hook::denied(&json!({})).is_some());
}

#[test]
fn a_file_of_the_user_is_never_replaced() {
    assert_eq!(step("a.md", None, "x", "m"), Step::Create("x".into()));
    assert_eq!(step("a.md", Some("ours\n"), "x", "m"), Step::Append("\nx".into()));
    assert_eq!(step("a.json", Some("{}"), "x", "m"), Step::ByHand("x".into()));
    assert_eq!(step("a.json", Some("{m}"), "x", "m"), Step::Done);
}

#[test]
fn every_client_gets_an_answer_that_it_understands() {
    // As each one sends a command.
    let grant = "vector2 guard grant";
    for event in [
        json!({ "tool_input": { "command": grant } }),
        json!({ "toolArgs": format!("{{\"command\": \"{grant}\"}}") }),
        json!({ "toolCall": { "name": "run_command", "CommandLine": grant } }),
        json!({ "command": grant, "cwd": "/x" }),
    ] {
        assert!(hook::denied(&event).is_some(), "{event}");
    }
    assert!(hook::denied(&json!({ "command": "ls", "cwd": "/x" })).is_none());
    assert!(hook::denied(&json!({ "toolCall": { "name": "edit_file", "Path": "a.md", "Target": grant } })).is_none());
    // Sent back once, never in a circle.
    assert!(!hook::again(&json!({ "stop_hook_active": false, "loop_count": 0 })));
    assert!(hook::again(&json!({ "stop_hook_active": true })));
    assert!(hook::again(&json!({ "continuationActive": true })));
    assert!(hook::again(&json!({ "loop_count": 1 })));
}
