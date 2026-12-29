//! The lines of `vector2 doctor`: one per check, as text or as JSON.

use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    Ok,
    Warning,
    Fault,
}

impl Level {
    fn word(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warning => "warning",
            Self::Fault => "fault",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Line {
    pub level: Level,
    pub check: String,
    pub text: String,
    /// What to do. Empty for ok.
    pub fix: String,
}

#[derive(Debug, Default)]
pub(crate) struct Report(pub Vec<Line>);

impl Report {
    pub fn ok(&mut self, check: impl Into<String>, text: impl Into<String>) {
        self.add(Level::Ok, check, text, "");
    }

    pub fn warning(&mut self, check: impl Into<String>, text: impl Into<String>, fix: impl Into<String>) {
        self.add(Level::Warning, check, text, fix);
    }

    pub fn fault(&mut self, check: impl Into<String>, text: impl Into<String>, fix: impl Into<String>) {
        self.add(Level::Fault, check, text, fix);
    }

    fn add(&mut self, level: Level, check: impl Into<String>, text: impl Into<String>, fix: impl Into<String>) {
        // One line each, whatever an error of the system says.
        let flat = |text: String| v2_config::redact::redact(&text).replace(['\n', '\r'], " ");
        // The line adds its own point between the two.
        let text = flat(text.into()).trim_end_matches('.').to_owned();
        self.0.push(Line { level, check: check.into(), text, fix: flat(fix.into()) });
    }

    pub fn code(&self) -> i32 {
        i32::from(self.0.iter().any(|line| line.level == Level::Fault))
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for line in &self.0 {
            out.push_str(&format!("{:<8} {}: {}", line.level.word(), line.check, line.text));
            if !line.fix.is_empty() {
                out.push_str(&format!(". {}", line.fix));
            }
            out.push('\n');
        }
        out
    }

    pub fn json(&self) -> String {
        let checks: Vec<_> = self
            .0
            .iter()
            .map(|line| json!({"check": line.check, "level": line.level.word(), "text": line.text, "fix": line.fix}))
            .collect();
        format!("{}\n", json!({"format": 1, "checks": checks}))
    }
}
