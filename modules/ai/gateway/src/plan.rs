//! A chat request as the module holds it: messages, replayed tool calls, tool
//! results, tools, and the options. Every size and count has its limit here.

use crate::error::refused;
use v2_sdk::Error;

/// The most messages of one request, and the most of each tool-call list.
pub(crate) const MAX_ITEMS: usize = 128;
/// The most bytes of text in one request (messages and tool results together).
pub(crate) const MAX_TEXT: usize = 262_144;
/// The most tools that one request offers.
pub(crate) const MAX_TOOLS: usize = 32;
/// The largest JSON Schema text, for a tool or for the typed answer.
pub(crate) const MAX_SCHEMA: usize = 16_384;
/// The largest arguments text of a tool call.
pub(crate) const MAX_ARGUMENTS: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    System,
    User,
    Assistant,
}

impl Role {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "system" => Some(Self::System),
            "user" => Some(Self::User),
            "assistant" => Some(Self::Assistant),
            _ => None,
        }
    }
}

/// A tool call that the model proposed earlier, replayed before its results.
#[derive(Clone, Debug)]
pub(crate) struct Call {
    pub(crate) id: String,
    pub(crate) name: String,
    /// JSON text of the arguments. Checked to be one JSON value.
    pub(crate) arguments: String,
}

/// The result of one tool call, sent back to the model.
#[derive(Clone, Debug)]
pub(crate) struct Answered {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) text: String,
}

/// A tool the model may call. `schema` is JSON Schema text of an object.
#[derive(Clone, Debug)]
pub(crate) struct Tool {
    pub(crate) name: String,
    pub(crate) about: String,
    pub(crate) schema: String,
}

/// One entry of the conversation, in order.
#[derive(Clone, Debug)]
pub(crate) enum Item {
    Text { role: Role, text: String, cache: bool },
    Calls(Vec<Call>),
    Results(Vec<Answered>),
}

/// The whole request, checked.
#[derive(Clone, Debug, Default)]
pub(crate) struct Plan {
    pub(crate) items: Vec<Item>,
    pub(crate) tools: Vec<Tool>,
    /// JSON Schema text for a typed answer.
    pub(crate) schema: Option<String>,
    pub(crate) max_output: Option<u64>,
    pub(crate) temperature: Option<f64>,
}

impl Plan {
    /// Checks the counts and sizes that do not depend on the model.
    pub(crate) fn check(&self) -> Result<(), Error> {
        let text_items = self.items.iter().filter(|item| matches!(item, Item::Text { .. })).count();
        if text_items == 0 || self.items.len() > MAX_ITEMS {
            return Err(refused("E_VALIDATION", "give from 1 to 128 messages, with calls and results counted in"));
        }
        let mut bytes = 0usize;
        for item in &self.items {
            match item {
                Item::Text { text, .. } => bytes += checked_text(text)?,
                Item::Calls(calls) => {
                    if calls.is_empty() || calls.len() > MAX_ITEMS {
                        return Err(refused("E_VALIDATION", "give from 1 to 128 tool calls to replay"));
                    }
                    for call in calls {
                        check_id(&call.id, &call.name)?;
                        if call.arguments.len() > MAX_ARGUMENTS || serde_json::from_str::<serde_json::Value>(&call.arguments).is_err() {
                            return Err(refused("E_VALIDATION", "a tool call needs arguments that are one JSON value of at most 64 KiB"));
                        }
                    }
                }
                Item::Results(results) => {
                    if results.is_empty() || results.len() > MAX_ITEMS {
                        return Err(refused("E_VALIDATION", "give from 1 to 128 tool results"));
                    }
                    for answer in results {
                        check_id(&answer.id, &answer.name)?;
                        bytes += checked_text(&answer.text)?;
                    }
                }
            }
        }
        if bytes > MAX_TEXT {
            return Err(refused("E_VALIDATION", "the messages and results are larger than 256 KiB"));
        }
        self.check_turns()?;
        self.check_tools()
    }

    /// Every call has its result before the next message, and no result comes without
    /// its call. A provider refuses anything else, with a text that says little.
    fn check_turns(&self) -> Result<(), Error> {
        let mut open: Vec<&str> = Vec::new();
        for item in &self.items {
            match item {
                Item::Results(results) => {
                    for answer in results {
                        let Some(at) = open.iter().position(|id| *id == answer.id) else {
                            return Err(refused("E_VALIDATION", "a tool result must follow the call that it answers"));
                        };
                        open.swap_remove(at);
                    }
                }
                Item::Text { .. } | Item::Calls(_) if !open.is_empty() => return Err(unanswered()),
                Item::Text { .. } => {}
                Item::Calls(calls) => open.extend(calls.iter().map(|call| call.id.as_str())),
            }
        }
        if open.is_empty() { Ok(()) } else { Err(unanswered()) }
    }

    fn check_tools(&self) -> Result<(), Error> {
        if self.tools.len() > MAX_TOOLS {
            return Err(refused("E_VALIDATION", "offer from 0 to 32 tools"));
        }
        for (index, tool) in self.tools.iter().enumerate() {
            let name_ok = (1..=64).contains(&tool.name.len())
                && tool.name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
            if !name_ok {
                return Err(refused("E_VALIDATION", "name each tool with 1 to 64 letters, digits, _ or -"));
            }
            if self.tools[..index].iter().any(|seen| seen.name == tool.name) {
                return Err(refused("E_VALIDATION", "give each tool a different name"));
            }
            if tool.about.len() > 1024 {
                return Err(refused("E_VALIDATION", "describe each tool in up to 1024 bytes"));
            }
            check_schema(&tool.schema, "a tool schema")?;
        }
        if let Some(schema) = &self.schema {
            check_schema(schema, "the answer schema")?;
        }
        Ok(())
    }
}

fn unanswered() -> Error {
    refused("E_VALIDATION", "give the result of every tool call before the next message")
}

/// Text with no zero byte, and its length in bytes.
fn checked_text(text: &str) -> Result<usize, Error> {
    if text.contains('\0') {
        return Err(refused("E_VALIDATION", "the text must not contain a zero byte"));
    }
    Ok(text.len())
}

fn check_id(id: &str, name: &str) -> Result<(), Error> {
    if id.is_empty() || id.len() > 8192 || id.contains('\0') {
        return Err(refused("E_VALIDATION", "a tool call id is 1 to 8192 bytes with no zero byte"));
    }
    if name.is_empty() || name.len() > 64 {
        return Err(refused("E_VALIDATION", "a tool name is 1 to 64 bytes"));
    }
    Ok(())
}

/// JSON Schema text of an object, at most 16 KiB.
fn check_schema(text: &str, what: &str) -> Result<(), Error> {
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|_| refused("E_VALIDATION", format!("{what} must be JSON Schema text")))?;
    if text.len() > MAX_SCHEMA || value.get("type").and_then(serde_json::Value::as_str) != Some("object") {
        return Err(refused("E_VALIDATION", format!("{what} must be a JSON object schema of at most 16 KiB")));
    }
    Ok(())
}
