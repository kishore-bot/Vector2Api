//! "Suggestions" and "Advisor": what they show, and what their buttons do.
//! A button names a problem by its key, so an old button cannot mean another.

use serde_json::{Value, json};
use v2_studio_format::{Place, Problem};

use super::{Pending, Server};
use crate::features::change::{FileChange, plan};
use crate::features::suggestions::{self, Known, first_fix, key, ways};
use crate::features::tree::Node;
use crate::features::{agent, circle, ignore};
use crate::lsp::documents::Documents;
use crate::project::Vector2;
use crate::studio::advisor::{self, Advice, Way};
use crate::studio::html::Html;

const GONE: &str = "This suggestion is not there any more.";

impl Server {
    fn known(&self) -> Option<Known<'_>> {
        Some(Known {
            root: &self.project.as_ref()?.root,
            documents: &self.documents,
            checked: &self.checked,
        })
    }

    fn problem(&self, id: &str) -> Option<&Problem> {
        self.problems.iter().find(|problem| key(problem) == id)
    }

    /// The groups of "Suggestions" and how many lines they have.
    pub(super) fn suggestion_tree(&self) -> (Vec<Node>, usize) {
        match self.known() {
            Some(known) => (suggestions::tree(&known, &self.problems), self.problems.len()),
            None => (Vec::new(), 0),
        }
    }

    /// Why the view is empty, or what one of its buttons needs.
    pub(super) fn suggestion_note(&self) -> Option<String> {
        let ready = self.project.as_ref().is_some_and(|p| matches!(p.vector2, Vector2::Found(_)));
        // Without a `vector2` to ask, say that and not that nothing was found.
        if !ready {
            return self.message();
        }
        let note = self.check_note.clone().or_else(|| {
            self.problems.is_empty().then(|| "No suggestion.".to_owned())
        });
        match (note, self.missing.get("format")) {
            (Some(note), Some(format)) => Some(format!("{note} {format}")),
            (note, format) => note.or_else(|| format.cloned()),
        }
    }

    /// The two regions of the tab "Advisor".
    pub(super) fn advisor(&self) -> (Html, Html) {
        let selected = self.advised.as_deref();
        let note = self.check_note.as_deref();
        let list = advisor::list(&self.problems, selected, note);
        let found = selected.and_then(|id| Some((id, self.problem(id)?, self.known()?)));
        let advice = found.map(|(id, problem, known)| Advice {
            key: id,
            problem,
            circle: circle::parse(&problem.code, &problem.text),
            ways: ways(problem)
                .into_iter()
                .map(|fix| Way {
                    text: &fix.text,
                    change: (!fix.edits.is_empty()).then(|| {
                        plan(known.root, known.documents, known.checked, &fix.edits)
                    }),
                })
                .collect(),
            ignore: ignore::known(problem),
        });
        (list, advisor::detail(advice.as_ref()))
    }

    /// Puts in only what changed, so the page keeps its focus and scroll.
    pub(super) fn refresh_advisor(&mut self) {
        let (list, detail) = self.advisor();
        let now = (list.finish(), detail.finish());
        if now.0 != self.shown_advice.0 {
            self.notify("v2/studio/patch", json!({"region": "advice", "html": now.0}));
        }
        if now.1 != self.shown_advice.1 {
            self.notify("v2/studio/patch", json!({"region": "detail", "html": now.1}));
        }
        self.shown_advice = now;
    }

    pub(super) fn advise(&mut self, id: String) {
        self.advised = Some(id);
        self.refresh_advisor();
        self.refresh_ai();
    }

    /// The line of the problem, or of one step of its circle.
    pub(super) fn show_suggestion(&mut self, id: &str, step: Option<usize>) {
        let Some(problem) = self.problem(id) else {
            return self.show(GONE);
        };
        let at = match step {
            None => problem.at.clone(),
            Some(number) => circle::parse(&problem.code, &problem.text)
                .and_then(|circle| circle.steps.into_iter().nth(number)?.at)
                .map(|(file, line)| Place {
                    file,
                    line,
                    column: 1,
                    end_column: 0,
                }),
        };
        if let Some(at) = at {
            self.go(&at);
        }
    }

    pub(super) fn copy_for_agent(&mut self, id: &str) {
        let text = self
            .problem(id)
            .zip(self.project.as_ref())
            .map(|(problem, project)| agent::text(&project.root, problem));
        match text {
            Some(text) => self.effect(json!({
                "kind": "clipboard",
                "text": text,
                "message": "Copied. Paste it to your AI agent.",
            })),
            None => self.show(GONE),
        }
    }

    /// `idea`: which way out; None for the first that may be made.
    pub(super) fn apply(&mut self, id: &str, idea: Option<usize>) {
        let found = self.problem(id).zip(self.known());
        let files = found.ok_or(GONE).and_then(|(problem, known)| match idea {
            None => first_fix(&known, problem).ok_or("No fix may be made now. Save your files."),
            Some(number) => {
                let fix = ways(problem).into_iter().nth(number).ok_or(GONE)?;
                plan(known.root, known.documents, known.checked, &fix.edits)
                    .map_err(|blocked| blocked.text())
            }
        });
        match files {
            Ok(files) => self.send_change("Vector2API fix", &files),
            Err(why) => self.show(why),
        }
    }

    /// Asks for the reason; the answer comes to `typed`.
    pub(super) fn ask_reason(&mut self, id: &str) {
        if !self.problem(id).is_some_and(ignore::known) {
            return self.show(GONE);
        }
        let asked = self.ask(
            "v2/input",
            json!({"title": "Ignore with a reason", "prompt": "Why is this fine? It is written above the line."}),
        );
        self.pending.insert(asked, Pending::Reason(id.to_owned()));
    }

    pub(super) fn typed(&mut self, id: &str, result: &Value) {
        // Null: the developer closed the box.
        let Some(why) = result.as_str() else {
            return;
        };
        let found = self.problem(id).zip(self.known());
        let files = found
            .ok_or(GONE)
            .and_then(|(problem, known)| ignore::change(&known, problem, why));
        match files {
            Ok(files) => self.send_change("Vector2API ignore", &files),
            Err(why) => self.show(why),
        }
    }

    /// The editor compares each text once more, changes it and saves.
    fn send_change(&mut self, label: &str, files: &[FileChange]) {
        let asked = self.ask("v2/apply", json!({"label": label, "files": files}));
        self.pending.insert(asked, Pending::Applied);
    }

    pub(super) fn applied(&mut self, result: &Value) {
        if result.as_bool() == Some(true) {
            self.run_check();
            self.run_explain();
        } else {
            self.show("Not applied: the file is not the one that was checked. Save it, and the check runs again.");
        }
    }

    /// A file that has an offer was typed in. The views are made again only
    /// when it becomes unsaved or saved, not on each key.
    pub(super) fn typed_in(&mut self, address: &str) {
        let Some(path) = Documents::path(address).filter(|path| self.checked.holds(path)) else {
            return;
        };
        let flipped = match self.documents.unsaved(&path) {
            true => self.unsaved.insert(address.to_owned()),
            false => self.unsaved.remove(address),
        };
        if flipped {
            self.push_state();
            self.refresh_advisor();
        }
    }

    /// A file was saved or closed: it is not unsaved any more.
    pub(super) fn settled(&mut self, address: &str) {
        if self.unsaved.remove(address) {
            self.push_state();
            self.refresh_advisor();
        }
    }
}
