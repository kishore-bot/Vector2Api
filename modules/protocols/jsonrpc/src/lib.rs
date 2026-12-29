//! JSON-RPC 2.0 over one request body (jsonrpc.org/specification).
//!
//! [`read`] takes one request or notification with limits on size, depth and id.
//! The `params` stay as the raw text of the body, so they are not parsed twice.
//! A batch is refused: the protocols that link this part do not allow one.
//! [`result`] and [`error`] write an answer into one buffer.

mod depth;
mod fault;
mod read;
mod write;

#[cfg(test)]
mod tests;

pub use fault::{Fault, INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND, PARSE_ERROR};
pub use read::{Id, Limits, Message, read};
pub use write::{error, result, text};

/// The raw JSON text of a value, borrowed from the body.
pub use serde_json::value::RawValue;
