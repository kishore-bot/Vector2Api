//! What the hooks of Claude Code, Codex and Copilot call. `before` refuses the
//! plain commands that only a person runs; `after` checks the files on disk and
//! tells the agent. Neither uses a grant.
//!
//! `before` reads the visible text of a command. A command that hides its words
//! passes it, so it is a reminder, not a wall.

use std::io::{self, Read};

use serde_json::{Value, json};
use v2_devtools_core::{Level, Options, review};

use crate::places;

const MOST_EVENT: u64 = 1024 * 1024;
const MOST_TOLD: usize = 20;
pub const CLIENTS: [&str; 5] = ["claude", "codex", "copilot", "cursor", "antigravity"];
/// Words of commands and paths that are for a person only.
const PERSON: [&str; 7] = [
    "guard grant", "task start", "task end", "v2-task start", "v2-task end",
    "v2-guard grant", ".local/state/vector2/guard",
];
pub const REFUSAL: &str = "Only a person runs `guard grant` and `task start` or `end`. Ask them.";

/// Why a tool call is refused before it runs.
pub fn denied(event: &Value) -> Option<&'static str> {
    // Claude Code and Codex, Copilot, Antigravity; Cursor sends the command itself.
    let input = event.get("tool_input").or_else(|| event.get("toolArgs")).or_else(|| event.get("toolCall"));
    let input = input.or_else(|| event.get("command").map(|_| event));
    let Some(input) = input else {
        return Some("the hook got no tool input, so the call is not checked");
    };
    // Only what runs or what is written to: the text of a file may name these.
    let text = match input {
        // Copilot sends the arguments as JSON in a text.
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => told(&Value::Object(map)),
            _ => text.clone(),
        },
        other => told(other),
    };
    // A `\` hides a letter in a Linux shell, and parts the folders of a path on Windows.
    let named = |between: &str| {
        let plain = text.replace(['"', '\''], "").replace('\\', between);
        let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
        PERSON.iter().any(|word| plain.contains(word))
    };
    (named("") || named("/")).then_some(REFUSAL)
}

fn told(input: &Value) -> String {
    ["command", "file_path", "path", "notebook_path", "CommandLine", "Path"]
        .iter()
        .filter_map(|key| input.get(key))
        .map(|value| match value {
            Value::String(text) => text.clone(),
            Value::Array(words) => {
                words.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")
            }
            _ => String::new(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn deny(client: &str, why: &str) -> Value {
    let answer = json!({ "permissionDecision": "deny", "permissionDecisionReason": why });
    match client {
        "antigravity" => json!({ "decision": "deny", "reason": why }),
        "cursor" => json!({ "permission": "deny", "agent_message": why, "user_message": why }),
        "copilot" => answer,
        _ => {
            let mut inner = answer;
            inner["hookEventName"] = "PreToolUse".into();
            json!({ "hookSpecificOutput": inner })
        }
    }
}

/// The answer that sends the agent back to work instead of ending.
fn go_on(client: &str, why: &str) -> Value {
    match client {
        "antigravity" => json!({ "decision": "continue", "reason": why }),
        "cursor" => json!({ "followup_message": why }),
        _ => json!({ "decision": "block", "reason": why }),
    }
}

/// Whether the agent was sent back already in this turn. Once is a reminder, twice
/// would be a circle: what is left is a question for the person.
pub fn again(event: &Value) -> bool {
    let flag = |name: &str| event.get(name).and_then(Value::as_bool).unwrap_or(false);
    let loops = event.get("loop_count").and_then(Value::as_u64).unwrap_or(0);
    flag("stop_hook_active") || flag("continuationActive") || loops > 0
}

/// What the agent is told after it changed files. None when all is well.
fn after() -> Option<String> {
    let found = places().and_then(|(root, home)| review(&root, &home, &Options::default()));
    let found = match found {
        Ok(found) => found,
        Err(error) => return Some(format!("vector2 guard could not check: {error}")),
    };
    let lines: Vec<String> = found
        .findings
        .iter()
        .filter(|finding| finding.rule.level >= Level::Ask)
        .take(MOST_TOLD)
        .map(v2_devtools_core::Finding::line)
        .collect();
    (!lines.is_empty()).then(|| format!("vector2 guard:\n{}", lines.join("\n")))
}

pub fn run(client: &str, when: &str) -> io::Result<u8> {
    if !CLIENTS.contains(&client) {
        return Err(io::Error::other(format!("name the client: {}", CLIENTS.join(", "))));
    }
    match when {
        "before" => {
            let mut text = String::new();
            let read = io::stdin().take(MOST_EVENT + 1).read_to_string(&mut text);
            let event = read.ok().filter(|size| *size as u64 <= MOST_EVENT);
            let event = event.and_then(|_| serde_json::from_str::<Value>(&text).ok());
            let why = match &event {
                Some(event) => denied(event),
                None => Some("the hook could not read the tool call"),
            };
            if let Some(why) = why {
                println!("{}", deny(client, why));
            }
        }
        "end" => {
            let mut text = String::new();
            let _ = io::stdin().take(MOST_EVENT).read_to_string(&mut text);
            let event: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if !again(&event)
                && let Some(told) = after()
            {
                println!("{}", go_on(client, &format!("{told}\nRepair what is refused. Tell the person what must be allowed.")));
            }
        }
        "after" => {
            if let Some(told) = after() {
                let answer = match client {
                    "copilot" => json!({ "additionalContext": told }),
                    _ => json!({ "decision": "block", "reason": told }),
                };
                println!("{answer}");
            }
        }
        _ => return Err(io::Error::other("say when: before, after or end")),
    }
    Ok(0)
}
