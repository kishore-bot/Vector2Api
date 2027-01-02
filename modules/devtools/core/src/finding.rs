//! One thing a rule found, and the table of the rules.

use v2_studio_format::{Check, FORMAT, Fix, Place, Problem};

/// What happens with a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Said, nothing is stopped.
    Tell,
    /// Stopped until a person grants it at a terminal.
    Ask,
    /// Stopped. No grant covers it; change the code.
    Refuse,
}

impl Level {
    pub fn word(self) -> &'static str {
        match self {
            Self::Tell => "tell",
            Self::Ask => "ask",
            Self::Refuse => "refuse",
        }
    }
}

/// A rule: its name, its level and what to write instead.
#[derive(Debug, Clone, Copy)]
pub struct Rule {
    pub id: &'static str,
    pub level: Level,
    pub fix: &'static str,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub rule: Rule,
    pub file: String,
    /// 0 when the finding is about the whole file.
    pub line: u32,
    pub text: String,
}

impl Finding {
    pub fn new(rule: Rule, file: &str, line: u32, text: impl Into<String>) -> Self {
        Self { rule, file: file.to_owned(), line, text: text.into() }
    }

    /// The JSON shape that editors read.
    pub fn problem(&self) -> Problem {
        Problem {
            code: self.rule.id.to_owned(),
            level: match self.rule.level {
                Level::Refuse => v2_studio_format::Level::Error,
                Level::Ask => v2_studio_format::Level::Warning,
                Level::Tell => v2_studio_format::Level::Info,
            },
            text: escape(&self.text),
            at: Some(Place { file: escape(&self.file), line: self.line, column: 1, end_column: 0 }),
            fix: Some(Fix { text: self.rule.fix.to_owned(), edits: Vec::new() }),
            why: None,
            ideas: Vec::new(),
        }
    }

    /// One line for a terminal or an agent.
    pub fn line(&self) -> String {
        let at = match self.line {
            0 => escape(&self.file),
            line => format!("{}:{line}", escape(&self.file)),
        };
        format!(
            "{} {} {at}: {}. {}",
            self.rule.level.word(),
            self.rule.id,
            escape(&self.text),
            self.rule.fix
        )
    }
}

/// Control and direction characters as escapes, so that a name in a change
/// cannot draw over the terminal of the person who reads it.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let hidden = c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
        match hidden {
            true => out.extend(c.escape_unicode()),
            false => out.push(c),
        }
    }
    out
}

/// The answer of `check --json`, in the shape of `vector2 check --json`.
pub fn check_answer(findings: &[Finding]) -> Check {
    Check { format: FORMAT, problems: findings.iter().map(Finding::problem).collect() }
}
