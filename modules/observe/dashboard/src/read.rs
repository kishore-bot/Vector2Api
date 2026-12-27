//! The lines of `vector2 pulse --follow --json` and the answer of
//! `vector2 pulse --json`. The app may print lines of its own.

use serde::Deserialize;
use v2_studio_format::{FORMAT, Head, Pulse};

/// The longest line of `--follow`, and the longest answer with all routes.
pub(crate) const MOST_LINE: usize = 64 * 1024;
pub(crate) const MOST_REPORT: usize = 4 << 20;

/// One route since the workers started. `vector2-studio-format` has no type for
/// this answer, so only what is drawn is read here.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Route {
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub route: String,
    pub requests: u64,
    #[serde(default)]
    pub errors: u64,
    #[serde(default)]
    pub slow: u64,
    #[serde(default)]
    pub p95_ms: Option<f64>,
    #[serde(default)]
    pub p99_ms: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct Report {
    #[serde(default)]
    pub app: String,
    pub routes: Vec<Route>,
}

#[derive(Debug)]
pub(crate) enum Line {
    Pulse(Box<Pulse>),
    /// Written by a newer vector2.
    Newer(u32),
    /// Not one of ours: the app or an error of the command.
    Other(String),
}

fn newer(text: &str) -> Option<u32> {
    let head: Head = serde_json::from_str(text).ok()?;
    (head.format > FORMAT).then_some(head.format)
}

pub(crate) fn line(text: &str) -> Line {
    if let Some(format) = newer(text) {
        return Line::Newer(format);
    }
    match serde_json::from_str::<Pulse>(text) {
        Ok(pulse) if pulse.format == FORMAT => Line::Pulse(Box::new(pulse)),
        _ => Line::Other(crate::clean::text(text)),
    }
}

/// The routes of one answer, or why there are none.
pub(crate) fn report(output: &str) -> Result<Report, String> {
    // The answer is the last line: the app may print while it is imported.
    let last = output
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    if let Some(format) = newer(last) {
        return Err(format!("format {format} is newer: update the module dashboard"));
    }
    serde_json::from_str(last).map_err(|_| match last.is_empty() {
        true => "vector2 pulse --json gave no answer".to_owned(),
        false => crate::clean::text(last),
    })
}
