//! The errors of the protocol (specification 5.4 and 9.5). The text says the
//! class and what to change, never a value of the app.

use serde_json::json;
use v2_jsonrpc::{Id, error};

/// The version this server speaks (specification 3.6: major and minor only).
pub(crate) const VERSION: &str = "1.0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fault {
    pub(crate) code: i64,
    /// The reason of `google.rpc.ErrorInfo`, for the errors of A2A.
    pub(crate) reason: Option<&'static str>,
    pub(crate) message: &'static str,
}

const fn a2a(code: i64, reason: &'static str, message: &'static str) -> Fault {
    Fault { code, reason: Some(reason), message }
}

const fn rpc(code: i64, message: &'static str) -> Fault {
    Fault { code, reason: None, message }
}

/// The same answer for a task that is not there and one of somebody else.
pub(crate) const NO_TASK: Fault = a2a(-32001, "TASK_NOT_FOUND", "Task not found.");
pub(crate) const NOT_CANCELABLE: Fault = a2a(-32002, "TASK_NOT_CANCELABLE", "The task has ended.");
pub(crate) const NO_PUSH: Fault = a2a(-32003, "PUSH_NOTIFICATION_NOT_SUPPORTED", "Push notifications are not offered.");
pub(crate) const BAD_MEDIA: Fault = a2a(-32005, "CONTENT_TYPE_NOT_SUPPORTED", "Send text or data parts, no files.");
pub(crate) const BAD_VERSION: Fault = a2a(-32009, "VERSION_NOT_SUPPORTED", "Send the header A2A-Version: 1.0.");

pub(crate) const fn unsupported(message: &'static str) -> Fault {
    a2a(-32004, "UNSUPPORTED_OPERATION", message)
}

pub(crate) const fn params(message: &'static str) -> Fault {
    rpc(-32602, message)
}

pub(crate) const INTERNAL: Fault = rpc(-32603, "Internal error.");
pub(crate) const FORBIDDEN: Fault = rpc(-32000, "Not permitted.");
pub(crate) const BUSY: Fault = rpc(-32000, "Too many calls at once. Try again when one has ended.");

impl Fault {
    /// The class of a status of `engine.call/1` that is not a success.
    pub(crate) fn of_status(status: i64) -> Self {
        match status {
            400 | 409 | 415 | 422 => params("The app refused these arguments."),
            401..=403 => FORBIDDEN,
            404 => params("The operation found nothing for these arguments."),
            429 | 503 => BUSY,
            _ => INTERNAL,
        }
    }

    pub(crate) fn body(&self, id: Option<Id<'_>>) -> Vec<u8> {
        let data = self.reason.map(|reason| {
            json!([{"@type": "type.googleapis.com/google.rpc.ErrorInfo", "reason": reason, "domain": "a2a-protocol.org"}])
                .to_string()
        });
        error(id, self.code, self.message, data.as_deref())
    }
}
