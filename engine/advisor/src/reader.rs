//! A streamed answer, read with the parsers of `v2-llm`.

use v2_llm::Event;
use v2_llm::kind::Kind;
use v2_llm::sse::Lines;
use v2_llm::stream::Parser;

use crate::ask::{Answered, Refused};

pub(crate) struct Reader {
    lines: Lines,
    parser: Parser,
    text: String,
    used: u64,
    stop: Option<String>,
    broken: bool,
}

impl Reader {
    pub fn new(kind: Kind) -> Self {
        Self { lines: Lines::default(), parser: Parser::new(kind), text: String::new(), used: 0, stop: None, broken: false }
    }

    /// `false`: nothing more is wanted.
    pub fn feed(&mut self, bytes: &[u8], told: &mut dyn FnMut(&str)) -> bool {
        let Ok(payloads) = self.lines.feed(bytes) else {
            self.broken = true;
            return false;
        };
        for payload in payloads {
            let mut events = Vec::new();
            let Ok(ended) = self.parser.feed(&payload, &mut events) else {
                self.broken = true;
                return false;
            };
            for event in events {
                match event {
                    Event::Text(text) => {
                        told(&text);
                        self.text.push_str(&text);
                    }
                    Event::Usage(usage) => self.used = usage.input.saturating_add(usage.output),
                    Event::Stop(reason) => self.stop = Some(reason),
                    // No tool is offered, so no call means anything.
                    Event::Call(_) => {}
                }
            }
            if ended {
                return false;
            }
        }
        true
    }

    /// What came. A stream that stopped before its end is not an answer.
    pub fn end(self) -> Result<Answered, Refused> {
        let text = match (&self.stop, self.broken) {
            (_, true) => Some("the answer of the AI cannot be read"),
            (None, _) => Some("the answer stopped before its end. Ask again"),
            (Some(stop), _) if ["length", "max_tokens", "MAX_TOKENS"].contains(&stop.as_str()) => {
                Some("the answer was cut at its limit. Raise max_answer in [advisor]")
            }
            _ => None,
        };
        match text {
            Some(text) => Err(Refused { text: text.into(), charge: true }),
            None => Ok(Answered { text: self.text, used: self.used }),
        }
    }
}
