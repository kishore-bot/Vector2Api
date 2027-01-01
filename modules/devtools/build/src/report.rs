//! What the command says: lines for a person, or one line of JSON.

use std::collections::BTreeMap;

use serde_json::json;

use crate::names::Why;
use crate::trial::Trial;

#[derive(Debug)]
pub struct Report {
    pub name: String,
    pub version: String,
    pub flavor: String,
    pub platform: &'static str,
    pub python: String,
    pub modules: Vec<String>,
    /// Installed here and not in use.
    pub unused: usize,
    pub libraries: Vec<String>,
    pub left: Vec<(String, Why)>,
    /// What else stays out, in words.
    pub left_words: Vec<String>,
    pub notes: Vec<String>,
    pub trial: Trial,
    pub file: String,
    pub bytes: u64,
    /// Unpacked.
    pub content_bytes: u64,
    pub sha256: String,
}

fn megabytes(bytes: u64) -> String {
    let tenths = bytes.saturating_mul(10).div_ceil(1_000_000);
    format!("{}.{} MB", tenths / 10, tenths % 10)
}

/// Control characters as escapes: a file name must not draw over the terminal.
pub fn clean(text: &str) -> String {
    let hidden = |c: char| c.is_control() && c != '\n' || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
    text.chars().map(|c| if hidden(c) { c.escape_unicode().to_string() } else { c.to_string() }).collect()
}

fn short(names: &[&str]) -> String {
    match names.len() {
        0..=6 => names.join(", "),
        count => format!("{} and {} more", names[..6].join(", "), count - 6),
    }
}

impl Report {
    fn kept_out(&self, why: Why) -> Vec<&str> {
        self.left.iter().filter(|(_, one)| *one == why).map(|(name, _)| name.as_str()).collect()
    }

    pub fn text(&self) -> String {
        let mut out = format!("build  {} {} for {}, Python {}, flavor {}\n", self.name, self.version, self.platform, self.python, self.flavor);
        let mut line = |head: &str, text: &str| out.push_str(&format!("  {head:<11} {text}\n"));
        line("checked", &format!("vector2 check --flavor {}: ok", self.flavor));
        let modules = if self.modules.is_empty() { "none".to_owned() } else { self.modules.join(", ") };
        let unused = if self.unused == 0 { String::new() } else { format!(" ({} installed and not in use: left out)", self.unused) };
        line("modules", &format!("{modules}{unused}"));
        if !self.libraries.is_empty() {
            let names: Vec<&str> = self.libraries.iter().map(String::as_str).collect();
            line("libraries", &format!("{}, hashes ok", short(&names)));
        }
        line("left out", &self.left_words.join(", "));
        let secret = self.kept_out(Why::Secret);
        if !secret.is_empty() {
            line("never in", &format!("{} (keys, databases and .env files)", short(&secret)));
        }
        match &self.trial {
            Trial::Started { ready_ms, memory_mb } => {
                let memory = memory_mb.map_or_else(String::new, |size| format!(", {size} MB of memory"));
                line("started", &format!("ready in {ready_ms} ms{memory}"));
            }
            Trial::Skipped(why) | Trial::Failed(why) => line("NOT STARTED", why),
        }
        for note in &self.notes {
            line("note", note);
        }
        if self.flavor == "dev" {
            line("note", "a dev package is not for a public server");
        }
        out.push_str(&format!("{}   {} ({} unpacked)\nsha256 {}\n", self.file, megabytes(self.bytes), megabytes(self.content_bytes), self.sha256));
        out
    }

    pub fn json(&self) -> String {
        let mut left: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (word, why) in [("secret", Why::Secret), ("own", Why::Own), ("spare", Why::Spare)] {
            left.insert(word, self.kept_out(why));
        }
        let trial = match &self.trial {
            Trial::Started { ready_ms, memory_mb } => json!({"started": true, "ready_ms": ready_ms, "memory_mb": memory_mb}),
            Trial::Skipped(why) => json!({"started": false, "failed": false, "why": why}),
            Trial::Failed(why) => json!({"started": false, "failed": true, "why": why}),
        };
        json!({
            "format": 1, "file": self.file, "sha256": self.sha256, "bytes": self.bytes, "unpacked_bytes": self.content_bytes,
            "name": self.name, "version": self.version, "flavor": self.flavor, "platform": self.platform, "python": self.python,
            "modules": self.modules, "libraries": self.libraries, "left_out": left, "trial": trial, "notes": self.notes,
        })
        .to_string()
    }
}

pub fn failure(why: &str) -> String {
    json!({"format": 1, "error": why}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_names_what_never_goes_in_and_why_it_was_not_started() {
        let report = Report {
            name: "shop".into(), version: "1.4.0".into(), flavor: "dev".into(), platform: "linux-x86_64", python: "3.15.3".into(), modules: vec!["db".into()],
            unused: 6, libraries: vec![], left: vec![(".env".into(), Why::Secret), ("tests".into(), Why::Spare)], left_words: vec!["caches".into()], notes: vec![],
            trial: Trial::Skipped("this computer is Windows".into()), file: "dist/x.tar.gz".into(), bytes: 18_540_000, content_bytes: 60_000_001, sha256: "ab".into(),
        };
        let text = report.text();
        for part in ["never in    .env", "NOT STARTED this computer is Windows", "18.6 MB", "60.1 MB", "not for a public server", "6 installed"] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        let read: serde_json::Value = serde_json::from_str(&report.json()).unwrap();
        assert_eq!((&read["left_out"]["secret"][0], &read["trial"]["started"]), (&json!(".env"), &json!(false)));
        assert_eq!(clean("a\u{1b}[2J\nb"), "a\\u{1b}[2J\nb");
    }
}
