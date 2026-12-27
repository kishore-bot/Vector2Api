//! `vector2 format`, a module that a project may not have installed. The button
//! changes files on disk; the formatter of the editor only gets the new text.

use std::sync::mpsc::{self, SyncSender};
use std::time::Duration;

use serde_json::{Value, json};
use v2_studio_format::{Check, Level};

use super::{Event, Server};
use crate::lsp::message;
use crate::project::argv;
use crate::project::files::inside;
use crate::read;
use crate::run::tool::{self, Done, MAX_OUTPUT, Spec};

const WORD: &str = "format";
/// Files that may wait for the formatter.
const MOST_WAITING: usize = 32;

/// One file to format: the question, the address and the command.
pub struct Job {
    id: Value,
    address: String,
    spec: Spec,
}

/// One thread formats one file after the other. No job is dropped: each
/// question of the editor gets its answer.
pub fn formatter(events: SyncSender<Event>) -> SyncSender<Job> {
    let (jobs, waiting) = mpsc::sync_channel::<Job>(MOST_WAITING);
    std::thread::spawn(move || {
        while let Ok(Job { id, address, spec }) = waiting.recv() {
            let done = run(&spec, 30);
            // The text that was sent, to know that the answer still fits.
            let input = String::from_utf8(spec.input).unwrap_or_default();
            if events.send(Event::Formatted(id, address, input, done)).is_err() {
                return;
            }
        }
    });
    jobs
}

fn run(spec: &Spec, limit: u64) -> Done {
    let done = tool::to_end(spec, Duration::from_secs(limit), &|| false);
    done.unwrap_or_else(|error| Done {
        errors: error.to_string(),
        ..Done::default()
    })
}

/// The text for a `vector2` that has no `format`.
fn absent(done: &Done) -> Option<&'static str> {
    if done.code == Some(0) {
        None
    } else if done.errors.contains("needs the module format") {
        Some("Format needs a module. Run: vector2 install format, then \"Reload the app\".")
    } else if done.errors.contains("unknown command format") {
        Some("This vector2 is too old for format. Update it in .venv.")
    } else {
        None
    }
}

/// The smallest run of whole lines that turns `old` into `new`.
fn edits(old: &str, new: &str) -> Vec<Value> {
    if old == new {
        return Vec::new();
    }
    let before: Vec<&str> = old.split_inclusive('\n').collect();
    let after: Vec<&str> = new.split_inclusive('\n').collect();
    let start = before.iter().zip(&after).take_while(|(a, b)| a == b).count();
    let most = before.len().min(after.len()) - start;
    let ends = before.iter().rev().zip(after.iter().rev());
    let end = ends.take(most).take_while(|(a, b)| a == b).count();
    let range = json!({
        "start": {"line": start, "character": 0},
        "end": {"line": before.len() - end, "character": 0},
    });
    vec![json!({"range": range, "newText": after[start..after.len() - end].concat()})]
}

impl Server {
    /// Runs `args` on a thread of its own, for a command of which only one
    /// runs at a time.
    fn once(&self, args: Vec<String>, limit: u64, then: fn(Done) -> Event) -> bool {
        let Some(spec) = self.spec(args) else {
            return false;
        };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let _ = events.send(then(run(&spec, limit)));
        });
        true
    }

    /// Learns whether the button can work, without touching a file.
    pub(super) fn probe_format(&self) {
        self.once(argv::format_probe(), 30, Event::FormatProbe);
    }

    pub(super) fn format_probed(&mut self, done: &Done) {
        if let Some(why) = absent(done) {
            self.missing.insert(WORD, why.to_owned());
            self.push_state();
        }
    }

    pub(super) fn format_project(&mut self) {
        if let Some(why) = self.missing.get(WORD).cloned() {
            return self.show(&why);
        }
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        if self.documents.any_unsaved(&root) {
            return self.show("Not formatted: save your files first.");
        }
        if !self.formatting && self.once(argv::format_all(), 120, Event::FormattedAll) {
            self.formatting = true;
        }
    }

    pub(super) fn formatted_all(&mut self, done: &Done) {
        self.formatting = false;
        if let Some(why) = absent(done) {
            self.missing.insert(WORD, why.to_owned());
            self.push_state();
            return self.show(why);
        }
        match read::answer::<Check>(&done.out) {
            Ok(check) => {
                let mut left = 0;
                for problem in &check.problems {
                    // The command could not run at all: say its own words.
                    if problem.code == "format.failed" {
                        self.show(&crate::run::clean::line(&problem.text));
                        continue;
                    }
                    left += u32::from(problem.level == Level::Error);
                    let at = problem.at.as_ref().map_or("", |at| &at.file);
                    let line = format!("{at}: {}", problem.text);
                    self.log(WORD, &crate::run::clean::line(&line));
                }
                if left > 0 {
                    self.show(&format!(
                        "vector2 format left {left} file(s) as they are. See the output \"Vector2API format\"."
                    ));
                }
            }
            Err(refused) => {
                let text = self.refused("format", &refused, done);
                self.show(&text);
            }
        }
        // The files on disk may be other ones now.
        self.run_check();
        self.run_explain();
    }

    /// `textDocument/formatting`. Answered later, always.
    pub(super) fn format_document(&mut self, id: Value, params: &Value) {
        let address = params.pointer("/textDocument/uri").and_then(Value::as_str);
        let address = address.unwrap_or_default();
        if let Some(why) = self.missing.get(WORD).cloned() {
            // Asked by hand: say why nothing happens. A save stays quiet.
            if params.get("save").and_then(Value::as_bool) != Some(true) {
                self.show(&why);
            }
            return self.send(&message::result(id, Value::Null));
        }
        let asked = || {
            let root = &self.project.as_ref()?.root;
            let name = self.relative(address)?;
            inside(root, &name)?;
            let mut spec = self.spec(argv::format_stdin(&name).ok()?)?;
            spec.input = self.documents.text(address)?.as_bytes().to_vec();
            Some(spec)
        };
        let queued = asked().is_some_and(|spec| {
            let job = Job {
                id: id.clone(),
                address: address.to_owned(),
                spec,
            };
            self.formatter.try_send(job).is_ok()
        });
        if !queued {
            self.send(&message::result(id, Value::Null));
        }
    }

    pub(super) fn formatted(&mut self, id: Value, address: &str, input: &str, done: &Done) {
        // A refused text gives no output: decided by the exit code. The answer
        // fits only the text that was sent.
        let whole = done.out.len() < MAX_OUTPUT;
        let same = self.documents.text(address) == Some(input);
        let found = if done.code == Some(0) && whole && same {
            json!(edits(input, &done.out))
        } else {
            Value::Null
        };
        self.send(&message::result(id, found));
        if let Some(why) = absent(done) {
            if self.missing.insert(WORD, why.to_owned()).is_none() {
                self.show(why);
                self.push_state();
            }
        } else if done.code != Some(0) {
            for line in done.errors.lines().take(20) {
                self.log(WORD, &crate::run::clean::line(line));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::edits;

    #[test]
    fn only_the_changed_lines_are_replaced() {
        let made = edits("a\nb \nc\n", "a\nb\nc\n");
        assert_eq!(made[0]["range"]["start"]["line"], 1);
        assert_eq!(made[0]["range"]["end"]["line"], 2);
        assert_eq!(made[0]["newText"], "b\n");
        assert!(edits("a\n", "a\n").is_empty());
    }
}
