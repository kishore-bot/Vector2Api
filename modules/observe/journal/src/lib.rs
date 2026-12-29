//! What AI agents did, in bounded lists in `.vector/pulse/agents/` of the app.
//! No port and no service: a reader reads the files.

/// The redaction of answers to coding agents, shared as one file.
#[allow(dead_code)]
#[path = "../../../devtools/core/src/credentials.rs"]
mod credentials;
mod files;
mod read;
mod record;
#[cfg(test)]
mod tests;

pub use read::read;
pub use record::{Coding, Ended, Journal, MOST_CODING, MOST_RUNS, MOST_STEPS};

/// The form of the files and of the answer of `vector2 pulse --agents --json`.
pub const FORMAT: u32 = 1;
/// The longest text that is kept, in bytes.
pub const MOST_TEXT: usize = 500;

/// A text that may be written: secrets hidden FIRST, so a cut cannot split one
/// so that it is no longer seen, then cut at a character.
pub fn safe_text(text: &str) -> String {
    let mut text = credentials::redact(text);
    text.truncate(text.floor_char_boundary(MOST_TEXT));
    text
}

/// A name or a code: short, and without control characters.
pub(crate) fn name(text: &str) -> String {
    text.chars().take(128).map(|c| if c.is_control() { '?' } else { c }).collect()
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| u64::try_from(time.as_millis()).unwrap_or(u64::MAX))
}
