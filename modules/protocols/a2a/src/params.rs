//! The `params` of the methods (a2a.proto v1.0.1, JSON names in camelCase). The
//! field `tenant` is never read: the tenant is that of the caller.

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::wire::{BAD_MEDIA, Fault, NO_PUSH, params, unsupported};

const MOST_PARTS: usize = 16;
/// The longest question, as the module `agents` takes it.
const MOST_QUESTION: usize = 16 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Send {
    message: Option<Message>,
    configuration: Option<Configuration>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    message_id: Option<String>,
    context_id: Option<String>,
    task_id: Option<String>,
    role: Option<String>,
    parts: Option<Vec<Part>>,
}

#[derive(Deserialize)]
struct Part {
    text: Option<String>,
    raw: Option<Value>,
    url: Option<Value>,
    data: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Configuration {
    accepted_output_modes: Option<Vec<String>>,
    task_push_notification_config: Option<Value>,
    return_immediately: Option<bool>,
}

/// What a message asks for.
#[derive(Debug, PartialEq)]
pub(crate) enum Wanted {
    /// The skill that a data part names, or none, and the text.
    New { skill: Option<String>, text: String, arguments: Option<Map<String, Value>> },
    /// A message for a task that is there. Its parts are not used.
    Task(String),
}

#[derive(Debug, PartialEq)]
pub(crate) struct Sent {
    pub(crate) wanted: Wanted,
    pub(crate) context: Option<String>,
    /// Media types that the client takes. Empty: any.
    pub(crate) accepts: Vec<String>,
}

fn read<'a, T: Deserialize<'a>>(raw: &'a str) -> Result<T, Fault> {
    serde_json::from_str(raw).map_err(|_| params("The params do not have the form of this method."))
}

fn present(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

pub(crate) fn send(raw: &str) -> Result<Sent, Fault> {
    let send: Send = read(raw)?;
    let message = send.message.ok_or_else(|| params("message is missing."))?;
    let id = present(message.message_id).ok_or_else(|| params("message.messageId is missing."))?;
    if id.len() > 128 {
        return Err(params("message.messageId has at most 128 bytes."));
    }
    if message.role.as_deref() != Some("ROLE_USER") {
        return Err(params("message.role must be ROLE_USER."));
    }
    let parts = message.parts.unwrap_or_default();
    if parts.is_empty() || parts.len() > MOST_PARTS {
        return Err(params("message.parts holds from 1 to 16 parts."));
    }
    let mut accepts = Vec::new();
    if let Some(configuration) = send.configuration {
        if configuration.task_push_notification_config.is_some_and(|config| !config.is_null()) {
            return Err(NO_PUSH);
        }
        // The rights of the caller end with the request, so a run cannot outlive it.
        if configuration.return_immediately == Some(true) {
            return Err(unsupported("returnImmediately is not offered: a task runs as long as its request."));
        }
        accepts = configuration.accepted_output_modes.unwrap_or_default();
    }
    let mut text = String::new();
    let mut data = None;
    for part in parts {
        let kinds = [part.text.is_some(), part.raw.is_some(), part.url.is_some(), part.data.is_some()];
        if kinds.iter().filter(|kind| **kind).count() != 1 {
            return Err(params("A part holds exactly one of text, raw, url or data."));
        }
        if let Some(one) = part.text {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&one);
        } else if let Some(one) = part.data {
            if data.replace(one).is_some() {
                return Err(params("Send at most one data part."));
            }
        } else {
            return Err(BAD_MEDIA);
        }
    }
    if text.len() > MOST_QUESTION || text.contains('\0') {
        return Err(params("The text has at most 16384 bytes and no zero byte."));
    }
    let context = present(message.context_id);
    let wanted = match present(message.task_id) {
        Some(task) => Wanted::Task(task),
        None => new(data, text)?,
    };
    Ok(Sent { wanted, context, accepts })
}

fn new(data: Option<Value>, text: String) -> Result<Wanted, Fault> {
    let wrong = || params("A data part is {\"operation\": NAME, \"arguments\": {...}}.");
    let Some(data) = data else { return Ok(Wanted::New { skill: None, text, arguments: None }) };
    let Value::Object(mut data) = data else { return Err(wrong()) };
    let Some(Value::String(skill)) = data.remove("operation") else { return Err(wrong()) };
    let arguments = match data.remove("arguments") {
        None => None,
        Some(Value::Object(arguments)) => Some(arguments),
        Some(_) => return Err(wrong()),
    };
    if !data.is_empty() {
        return Err(wrong());
    }
    Ok(Wanted::New { skill: Some(skill), text, arguments })
}

#[derive(Deserialize)]
struct Named {
    id: Option<String>,
}

/// The `id` of `GetTask`, `CancelTask` and `SubscribeToTask`.
pub(crate) fn task_id(raw: &str) -> Result<String, Fault> {
    present(read::<Named>(raw)?.id).ok_or_else(|| params("id is missing."))
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Listing {
    pub(crate) context_id: String,
    pub(crate) status: Option<String>,
    pub(crate) page_size: Option<i64>,
    pub(crate) page_token: String,
    pub(crate) status_timestamp_after: Option<String>,
    pub(crate) include_artifacts: bool,
}

pub(crate) fn listing(raw: &str) -> Result<Listing, Fault> {
    let listing: Listing = read(raw)?;
    if listing.status_timestamp_after.is_some() {
        return Err(params("statusTimestampAfter is not offered: tasks have no times."));
    }
    if listing.page_size.is_some_and(|size| !(1..=100).contains(&size)) {
        return Err(params("pageSize is from 1 to 100."));
    }
    Ok(listing)
}
