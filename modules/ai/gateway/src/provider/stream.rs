//! The state of one stream: the calls that are still being written, and which event
//! ends the stream. The three providers differ only in their events.

use std::collections::BTreeMap;

use serde_json::Value;
use v2_sdk::Error;

use super::{Event, Usage, anthropic, gemini, openai};
use crate::error::unavailable;
use crate::kind::Kind;
use crate::plan::{Call, MAX_ARGUMENTS};

/// A tool call that is still arriving, in pieces.
#[derive(Default)]
struct Pending {
    id: String,
    name: String,
    arguments: String,
}

/// The most tool calls that one stream may start.
const MAX_CALLS: usize = 32;

/// The tool calls of a stream, by their index. They are sent when the stream says it is done.
#[derive(Default)]
pub(crate) struct Partial {
    calls: BTreeMap<u64, Pending>,
    /// Usage that arrives in pieces (Anthropic), kept until the end.
    pub(crate) usage: Usage,
}

impl Partial {
    /// An OpenAI delta: the first part has the id and the name, the rest add to the arguments.
    pub(crate) fn open_call(&mut self, index: u64, part: &Value) -> Result<(), Error> {
        let pending = self.slot(index)?;
        if let Some(id) = part.get("id").and_then(Value::as_str) {
            pending.id = id.to_owned();
        }
        let function = part.get("function");
        if let Some(name) = function.and_then(|f| f.get("name")).and_then(Value::as_str) {
            pending.name.push_str(name);
        }
        if let Some(text) = function.and_then(|f| f.get("arguments")).and_then(Value::as_str) {
            append(pending, text)?;
        }
        Ok(())
    }

    /// An Anthropic block that starts a tool call: its id and name.
    pub(crate) fn start(&mut self, index: u64, id: &str, name: &str) -> Result<(), Error> {
        let pending = self.slot(index)?;
        pending.id = id.to_owned();
        pending.name = name.to_owned();
        Ok(())
    }

    /// A piece of arguments text for the call at `index`.
    pub(crate) fn add(&mut self, index: u64, text: &str) -> Result<(), Error> {
        let pending = self.slot(index)?;
        append(pending, text)
    }

    /// The call at `index`, made when it is first seen. A stream with too many calls is refused.
    fn slot(&mut self, index: u64) -> Result<&mut Pending, Error> {
        if !self.calls.contains_key(&index) && self.calls.len() >= MAX_CALLS {
            return Err(unavailable());
        }
        Ok(self.calls.entry(index).or_default())
    }

    /// Sends the calls that are complete, in index order. A call without a name is refused.
    pub(crate) fn finish(&mut self, out: &mut Vec<Event>) {
        for (index, pending) in std::mem::take(&mut self.calls) {
            let id = if pending.id.is_empty() { format!("call-{index}") } else { pending.id };
            let arguments = if pending.arguments.is_empty() { "{}".to_owned() } else { pending.arguments };
            if pending.name.is_empty() {
                continue;
            }
            out.push(Event::Call(Call { id, name: pending.name, arguments }));
        }
    }
}

fn append(pending: &mut Pending, text: &str) -> Result<(), Error> {
    if pending.arguments.len() + text.len() > MAX_ARGUMENTS {
        return Err(Error::refused("E_VALIDATION", "a tool call is larger than 64 KiB"));
    }
    pending.arguments.push_str(text);
    Ok(())
}

/// The parser of one stream of one provider.
pub(crate) struct Parser {
    kind: Kind,
    partial: Partial,
    stopped: bool,
}

impl Parser {
    pub(crate) fn new(kind: Kind) -> Self {
        Self { kind, partial: Partial::default(), stopped: false }
    }

    /// Reads one `data:` payload. Returns `true` when the stream has ended.
    pub(crate) fn feed(&mut self, payload: &str, out: &mut Vec<Event>) -> Result<bool, Error> {
        if self.stopped {
            return Ok(true);
        }
        let ended = match self.kind {
            Kind::OpenAi if payload == "[DONE]" => true,
            Kind::OpenAi => {
                let value = parse(payload)?;
                openai::event(&mut self.partial, &value, out)?;
                false
            }
            Kind::Anthropic => {
                let value = parse(payload)?;
                anthropic::event(&mut self.partial, &value, out)?
            }
            Kind::Gemini => {
                let value = parse(payload)?;
                gemini::event(&value, out)?
            }
        };
        if ended {
            self.stopped = true;
        }
        Ok(ended)
    }

    /// `true` once the provider said it is done. A stream that ends before this is broken.
    pub(crate) const fn complete(&self) -> bool {
        self.stopped
    }
}

fn parse(payload: &str) -> Result<Value, Error> {
    serde_json::from_str(payload).map_err(|_| unavailable())
}
