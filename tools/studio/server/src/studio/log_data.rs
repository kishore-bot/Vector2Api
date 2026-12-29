//! The lines of the app that Studio keeps. A line of `[server] log = "json"` has
//! a level; every other line is kept as it is, without one. A level is never
//! guessed. Secrets were taken out by the engine before the line came here.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::run::clean;

/// The newest lines that are kept, here and in the page.
pub const MOST_LINES: usize = 2000;
/// A message, and the end of a traceback, that are kept of one line.
const MOST_MESSAGE: usize = 4096;
const MOST_TRACE: usize = 16 * 1024;
const MOST_TRACE_LINES: usize = 100;
const MOST_NAME: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warning,
    Error,
    Critical,
}

impl Level {
    pub fn read(word: &str) -> Option<Self> {
        Some(match word.to_ascii_uppercase().as_str() {
            "DEBUG" => Self::Debug,
            "INFO" => Self::Info,
            "WARNING" | "WARN" => Self::Warning,
            "ERROR" => Self::Error,
            "CRITICAL" => Self::Critical,
            _ => return None,
        })
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warning => "WARNING",
            Self::Error => "ERROR",
            Self::Critical => "CRITICAL",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Entry {
    /// Counts all lines since Studio started.
    pub number: u64,
    /// When the line came, in milliseconds since 1970.
    pub at_ms: u64,
    pub level: Option<Level>,
    pub logger: String,
    pub message: String,
    pub request_id: Option<String>,
    pub route: Option<String>,
    pub exception: Option<String>,
    /// A line of Studio itself: the app started or stopped.
    pub mark: bool,
}

/// Minutes from UTC to the clock of the person at the page. One Studio serves one window.
static ZONE: AtomicI32 = AtomicI32::new(0);

/// The page says it with each tab, as the app may run on another computer.
pub fn set_zone(minutes: i32) {
    ZONE.store(minutes.clamp(-1440, 1440), Relaxed);
}

/// The time of day at the page.
pub fn clock(ms: u64) -> String {
    clock_at(ms, ZONE.load(Relaxed))
}

fn clock_at(ms: u64, zone: i32) -> String {
    let second = (ms / 1000 % 86_400).cast_signed() + i64::from(zone) * 60;
    let second = second.rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", second / 3600, second / 60 % 60, second % 60)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| u64::try_from(time.as_millis()).unwrap_or(u64::MAX))
}

impl Entry {
    /// An error, or a line with a traceback: the assistant can be asked about it.
    pub fn failed(&self) -> bool {
        self.level >= Some(Level::Error) || self.traceback()
    }

    pub fn traceback(&self) -> bool {
        self.exception.is_some() || self.message.starts_with("Traceback")
    }

    /// The line as readable text, for the output of the editor and for Copy.
    pub fn text(&self) -> String {
        let mut text = String::new();
        if let Some(level) = self.level {
            text = format!("{} {}: ", level.word(), self.logger);
        }
        text.push_str(&self.message);
        if let Some(id) = &self.request_id {
            text.push_str(" request_id=");
            text.push_str(id);
        }
        if let Some(trace) = &self.exception {
            text.push('\n');
            text.push_str(trace);
        }
        text
    }
}

/// The names of one line of the engine, and no other.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    #[serde(rename = "timestamp")]
    _timestamp: String,
    level: String,
    logger: String,
    message: String,
    request_id: Option<String>,
    route: Option<String>,
    #[serde(rename = "kind")]
    _kind: Option<String>,
    #[serde(rename = "trace_id")]
    _trace_id: Option<String>,
    exception: Option<String>,
}

/// Each line cleaned on its own, so the line breaks stay.
fn block(text: &str) -> impl Iterator<Item = String> {
    text.lines().map(clean::line)
}

fn cut(mut text: String, most: usize) -> String {
    if text.len() > most {
        let mut at = most;
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        text.truncate(at);
        text.push_str(" ...");
    }
    text
}

/// The end of a traceback says what went wrong, so the end is kept.
fn end_of(trace: &str) -> String {
    let lines: Vec<String> = block(trace).collect();
    let mut from = lines.len().saturating_sub(MOST_TRACE_LINES);
    let mut size: usize = lines[from..].iter().map(String::len).sum();
    while size > MOST_TRACE && from + 1 < lines.len() {
        size -= lines[from].len();
        from += 1;
    }
    let text = lines[from..].join("\n");
    if from == 0 { text } else { format!("...\n{text}") }
}

/// Reads one line as it came, before anything is cut from it.
pub fn read(raw: &str) -> Entry {
    let wire = raw.starts_with('{').then(|| serde_json::from_str::<Wire>(raw).ok()).flatten();
    let level = wire.as_ref().and_then(|wire| Level::read(&wire.level));
    match wire.zip(level) {
        Some((wire, level)) => Entry {
            level: Some(level),
            logger: cut(clean::line(&wire.logger), MOST_NAME),
            message: cut(block(&wire.message).collect::<Vec<_>>().join("\n"), MOST_MESSAGE),
            request_id: wire.request_id.map(|id| cut(clean::line(&id), MOST_NAME)),
            route: wire.route.map(|route| cut(clean::line(&route), MOST_NAME)),
            exception: wire.exception.map(|trace| end_of(&trace)),
            ..Entry::default()
        },
        None => Entry {
            message: clean::line(raw),
            ..Entry::default()
        },
    }
}

#[derive(Debug, Default)]
pub struct Log {
    lines: VecDeque<Entry>,
    last: u64,
}

impl Log {
    pub fn add(&mut self, mut entry: Entry, at_ms: u64) -> &Entry {
        self.last += 1;
        entry.number = self.last;
        entry.at_ms = at_ms;
        if self.lines.len() == MOST_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(entry);
        &self.lines[self.lines.len() - 1]
    }

    pub fn mark(&mut self, text: String) {
        let entry = Entry {
            message: text,
            mark: true,
            ..Entry::default()
        };
        self.add(entry, now_ms());
    }

    pub fn clear(&mut self) {
        self.lines.clear();
    }

    pub fn last(&self) -> u64 {
        self.last
    }

    /// The lines after `number`.
    pub fn after(&self, number: u64) -> impl Iterator<Item = &Entry> {
        let from = self.lines.partition_point(|one| one.number <= number);
        self.lines.range(from..)
    }

    /// Whether lines after `number` are gone already.
    pub fn lost_after(&self, number: u64) -> bool {
        self.lines.front().is_some_and(|first| first.number > number + 1)
    }

    pub fn get(&self, number: u64) -> Option<&Entry> {
        self.after(number.checked_sub(1)?).next().filter(|one| one.number == number)
    }
}

#[cfg(test)]
mod tests {
    use super::{Level, Log, MOST_LINES, read};

    #[test]
    fn the_clock_is_that_of_the_page() {
        assert_eq!(super::clock_at(20 * 3_600_000, 330), "01:30:00");
        assert_eq!(super::clock_at(3_600_000, -300), "20:00:00");
    }

    #[test]
    fn a_line_of_the_engine_has_a_level_and_every_other_line_has_none() {
        let line = r#"{"timestamp":"2026-12-28T10:00:00Z","level":"WARNING","logger":"shop","message":"no price","request_id":"ab"}"#;
        let entry = read(line);
        assert_eq!((entry.level, entry.logger.as_str(), entry.message.as_str()), (Some(Level::Warning), "shop", "no price"));
        assert_eq!(entry.text(), "WARNING shop: no price request_id=ab");
        for plain in [
            "ERROR: something",
            r#"{"level":"ERROR"}"#,
            r#"{"timestamp":"t","level":"LOUD","logger":"a","message":"m"}"#,
            r#"{"timestamp":"t","level":"INFO","logger":"a","message":"m","extra":1}"#,
            "{not json",
        ] {
            let entry = read(plain);
            assert_eq!((entry.level, entry.message.as_str()), (None, plain));
        }
    }

    #[test]
    fn a_long_traceback_is_read_whole_and_its_end_is_kept() {
        let trace = format!("Traceback\\n{}KeyError: lost", "  File line\\n".repeat(2000));
        let line = format!(
            r#"{{"timestamp":"t","level":"ERROR","logger":"shop","message":"failed","exception":"{trace}"}}"#
        );
        assert!(line.len() > 4096);
        let entry = read(&line);
        let kept = entry.exception.expect("a traceback");
        assert!(kept.starts_with("...\n") && kept.ends_with("KeyError: lost") && kept.lines().count() == 101);
    }

    #[test]
    fn only_the_newest_lines_are_kept() {
        let mut log = Log::default();
        for at in 0..MOST_LINES + 10 {
            log.add(read(&at.to_string()), 0);
        }
        assert_eq!(log.after(0).count(), MOST_LINES);
        assert!(log.lost_after(0) && !log.lost_after(10));
        assert_eq!(log.get(11).expect("the first").message, "10");
        assert!(log.get(10).is_none() && log.get(0).is_none());
    }
}
