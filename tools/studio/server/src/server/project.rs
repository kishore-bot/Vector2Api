//! The project: finding it, `check`, `explain` and what the side bar shows.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Value, json};
use v2_studio_format::{Check, Explain};

use super::{Event, Server, messages};
use crate::features::change::Checked;
use crate::features::tree::{Node, tree};
use crate::features::{names, problems};
use crate::lsp::uri;
use crate::project::files::inside;
use crate::project::{Project, Vector2, argv};
use crate::read;
use crate::run::tool::{self, Done, NOT_STARTED, Spec};
use crate::studio::html::Html;
use crate::studio::side::{self, Side};

impl Server {
    pub(super) fn open_project(&mut self) {
        self.project = Project::find(&self.folders);
        self.version.clear();
        if let Some(spec) = self.spec(argv::version()) {
            let events = self.events.clone();
            std::thread::spawn(move || {
                if let Ok(done) = tool::to_end(&spec, Duration::from_secs(30), &|| false) {
                    let _ = events.send(Event::Version(done));
                }
            });
        }
        self.run_check();
        self.run_explain();
        self.probe_format();
        self.push_state();
    }

    /// Settings changed, or the developer asked: forget what is known.
    pub(super) fn reload(&mut self) {
        self.missing.clear();
        self.inspect.jobs.forget();
        self.inspect.slow.forget();
        self.inspect.database.forget();
        self.ai.forget();
        self.explain = None;
        self.problems.clear();
        self.checked = Checked::default();
        self.check_note = Some("Not checked yet.".into());
        self.open_project();
    }

    /// A command of the `vector2` of the project, or None without one.
    pub(super) fn spec(&self, args: Vec<String>) -> Option<Spec> {
        let project = self.project.as_ref()?;
        let Vector2::Found(program) = &project.vector2 else {
            return None;
        };
        Some(Spec {
            program: program.clone(),
            args,
            folder: project.root.clone(),
            env: Vec::new(),
            input: Vec::new(),
        })
    }

    pub(super) fn saved(&mut self, address: &str) {
        let ours = self
            .project
            .as_ref()
            .zip(crate::lsp::documents::Documents::path(address));
        let relevant = ours.is_some_and(|(project, path)| {
            let kind = path.extension().and_then(|e| e.to_str());
            path.starts_with(&project.root) && matches!(kind, Some("py" | "toml"))
        });
        if relevant {
            // A new `.venv` shows here without a reload of the editor.
            self.project = self.project.as_ref().map(|p| Project::at(p.root.clone()));
            self.run_check();
            self.run_explain();
            // An `[advisor]` that was just added turns the buttons on.
            let settings = address.ends_with(".toml") && !self.ai.shown.is_empty();
            if settings {
                self.run_advise(Some("--status"), None);
            }
        }
    }

    pub(super) fn run_check(&mut self) {
        if self.missing.contains_key("check") {
            return;
        }
        match argv::check(&self.settings.target, &self.settings.flavor) {
            Ok(args) => {
                if let Some(spec) = self.spec(args) {
                    self.checker.give(spec);
                }
            }
            Err(why) => self.log("check", &why),
        }
    }

    pub(super) fn run_explain(&mut self) {
        if self.missing.contains_key("explain") {
            return;
        }
        self.failure = None;
        match argv::explain(&self.settings.target, &self.settings.flavor) {
            Ok(args) => {
                if let Some(spec) = self.spec(args) {
                    self.explainer.give(spec);
                }
            }
            Err(why) => {
                self.log("check", &why);
                self.failure = Some(why);
            }
        }
    }

    /// Why an answer could not be used: in the log, and kept when the word is
    /// not there at all.
    pub(super) fn refused(
        &mut self,
        word: &'static str,
        refused: &read::Refused,
        done: &Done,
    ) -> String {
        let started = done.code != Some(NOT_STARTED);
        // No answer is not yet an old vector2: it may have crashed.
        let refined = match refused {
            read::Refused::TooOld => read::no_answer(&done.errors, &done.out, done.code),
            _ => refused.clone(),
        };
        let refused = &refined;
        let text = if done.timed_out {
            format!("vector2 {word} took too long and was stopped")
        } else if started {
            refused.text(word)
        } else {
            "the vector2 of .venv cannot be started".to_string()
        };
        self.log("check", &text);
        for line in done.errors.lines().take(200) {
            self.log("check", &crate::run::clean::line(line));
        }
        // Only a missing word is remembered, so a save does not ask again.
        let lasting = matches!(refused, read::Refused::TooOld | read::Refused::Newer(_));
        if lasting && started && !done.timed_out {
            self.missing.insert(word, text.clone());
        }
        text
    }

    pub(super) fn version_done(&mut self, done: &Done) {
        let line = done.out.lines().next().unwrap_or_default();
        self.version = crate::run::clean::line(line.trim());
        self.push_state();
    }

    pub(super) fn checked(&mut self, done: &Done) {
        (self.problems, self.check_note) = match read::answer::<Check>(&done.out) {
            Ok(check) => (check.problems, None),
            Err(refused) => (Vec::new(), Some(self.refused("check", &refused, done))),
        };
        self.checked = match &self.project {
            Some(project) => Checked::after(&project.root, &self.problems, done.started),
            None => Checked::default(),
        };
        let all = match &self.project {
            Some(project) => problems::diagnostics(&project.root, &self.documents, &self.problems),
            None => BTreeMap::new(),
        };
        for gone in self.marked.clone() {
            if !all.contains_key(&gone) {
                self.notify(
                    "textDocument/publishDiagnostics",
                    json!({"uri": gone, "diagnostics": []}),
                );
            }
        }
        self.marked = all.keys().cloned().collect();
        for (address, diagnostics) in all {
            self.notify(
                "textDocument/publishDiagnostics",
                json!({"uri": address, "diagnostics": diagnostics}),
            );
        }
        self.push_state();
        self.refresh_advisor();
    }

    pub(super) fn explained(&mut self, done: &Done) {
        match read::answer::<Explain>(&done.out) {
            Ok(explain) => {
                if let Some(error) = &explain.error {
                    // The app does not load now: what was known stays shown.
                    let error = crate::run::clean::line(error);
                    self.log("check", &error);
                    self.failure = Some(error);
                } else {
                    self.failure = None;
                    self.explain = Some(explain);
                }
            }
            Err(refused) => {
                self.failure = Some(self.refused("explain", &refused, done));
                self.explain = None;
            }
        }
        self.ask("workspace/codeLens/refresh", Value::Null);
        self.push_state();
        self.refresh_studio();
    }

    /// The one text that says why something is not shown.
    pub(super) fn message(&self) -> Option<String> {
        let Some(project) = &self.project else {
            return Some(messages::NO_PROJECT.into());
        };
        match project.vector2 {
            Vector2::Missing => Some(messages::NO_VENV.into()),
            Vector2::OtherSystem => Some(messages::OTHER_SYSTEM.into()),
            Vector2::Found(_) => self
                .missing
                .get("explain")
                .or(self.failure.as_ref())
                .cloned()
                .or_else(|| self.explain.is_none().then(|| messages::LOADING.into())),
        }
    }

    fn shown_tree(&self) -> Vec<Node> {
        let (Some(project), Some(explain)) = (&self.project, &self.explain) else {
            return Vec::new();
        };
        let mut nodes = tree(explain);
        for node in nodes
            .iter_mut()
            .flat_map(|feature| feature.children.iter_mut())
        {
            // A file of an answer becomes an address only inside the project.
            node.file = node
                .file
                .as_deref()
                .and_then(|file| inside(&project.root, file))
                .map(|path| uri::from_path(&path));
            node.label = names::short_line(&node.label);
        }
        nodes
    }

    /// The side panel as it is now.
    fn side(&self) -> Html {
        let (message, note) = (self.message(), self.suggestion_note());
        let project = self.project.as_ref().and_then(|project| project.root.file_name());
        let project = project.map(|name| name.to_string_lossy());
        let app = self.serving.address();
        let (suggestions, _) = self.suggestion_tree();
        side::view(&Side {
            running: self.serving.running(),
            url: app.map(|app| app.0),
            project: project.as_deref(),
            flavor: argv::flavor(&self.settings.flavor),
            message: message.as_deref(),
            tree: &self.shown_tree(),
            suggestions: &suggestions,
            note: note.as_deref(),
            format: !self.missing.contains_key("format"),
        })
    }

    pub(super) fn side_open(&self, nonce: &str) -> Value {
        json!({"html": side::page(nonce, &self.side())})
    }

    pub(super) fn push_state(&mut self) {
        let (_, count) = self.suggestion_tree();
        let badge = (count > 0).then(|| {
            json!({"value": count, "tooltip": format!("{count} suggestion(s)")})
        });
        let state = json!({
            "side": self.side().finish(),
            "badge": badge,
            "project": self.project.is_some(),
            "app": self.serving.state(),
            "version": self.version,
            "flavor": argv::flavor(&self.settings.flavor),
        });
        self.notify("v2/state", state);
    }
}
