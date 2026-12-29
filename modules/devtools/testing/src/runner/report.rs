//! What a run found, and the one command that repeats each finding.

use std::fmt;

use crate::judge::Kind;

use super::Options;

/// One broken route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// `METHOD path`.
    pub route: String,
    /// `Unit.method`.
    pub handler: String,
    pub kind: Kind,
    pub case: usize,
    /// What the case had that was strange.
    pub with: String,
    pub repeat: Repeat,
}

/// How a finding can be seen again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeat {
    /// The case alone, on a new database, showed it again.
    Alone,
    /// The case alone did not, so only the whole run is known to show it.
    Run,
    /// The case alone was not tried: no time was left, or the app did not start.
    Unchecked,
}

/// The result of a run.
#[derive(Debug, Default, Clone)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// Routes that were called.
    pub tried: usize,
    pub calls: usize,
    /// What was not called, and why.
    pub left_out: Vec<String>,
    /// Routes that were called and never answered 2xx, so little is known of them.
    pub not_reached: Vec<String>,
    pub notes: Vec<String>,
}

/// One word of a POSIX shell.
fn quoted(word: &str) -> String {
    let plain = |one: char| one.is_ascii_alphanumeric() || "._-/:".contains(one);
    if !word.is_empty() && word.chars().all(plain) {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

impl Report {
    /// 0 without findings, 1 with them, 2 when nothing was called.
    #[must_use]
    pub fn exit(&self) -> u8 {
        match (self.findings.is_empty(), self.calls) {
            (false, _) => 1,
            (true, 0) => 2,
            (true, _) => 0,
        }
    }

    #[must_use]
    pub fn written<'r>(&'r self, options: &'r Options) -> impl fmt::Display + 'r {
        Written { report: self, options }
    }
}

struct Written<'r> {
    report: &'r Report,
    options: &'r Options,
}

impl fmt::Display for Written<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { report, options } = self;
        for one in &report.findings {
            writeln!(f, "FINDING {}", one.kind.detail())?;
            writeln!(f, "  {} ({}), seed {}, case {}: {}", one.route, one.handler, options.seed, one.case, one.with)?;
            let mut command = format!("vector2 test --fuzz --app {} --seed {}", quoted(&options.app), options.seed);
            if one.repeat == Repeat::Run {
                writeln!(f, "  The case alone did not show it again. The command is that of the whole run.")?;
                command += &format!(" --cases {} --seconds {}", options.cases, options.time.as_secs());
                if let Some(route) = &options.route {
                    command += &format!(" --route {}", quoted(route));
                }
            } else {
                if one.repeat == Repeat::Unchecked {
                    writeln!(f, "  The case was not tried alone.")?;
                }
                command += &format!(" --route {} --case {}", quoted(&one.route), one.case);
            }
            writeln!(f, "  repeat: {command}")?;
        }
        let lists = [("left out", &report.left_out), ("not reached (never a 2xx)", &report.not_reached)];
        for (title, list) in lists {
            if !list.is_empty() {
                writeln!(f, "{title}:")?;
                for one in list {
                    writeln!(f, "  {one}")?;
                }
            }
        }
        for note in &report.notes {
            writeln!(f, "note: {note}")?;
        }
        writeln!(f, "{} routes, {} calls, {} findings", report.tried, report.calls, report.findings.len())
    }
}
