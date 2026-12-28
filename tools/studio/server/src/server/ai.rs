//! "Explain with AI", "Show what is sent" and Apply of a change of a model. All
//! the rules are in `vector2 advise`; this only starts it and shows its answer.
//! The key goes on standard input, never on the command line.

use serde_json::json;
use v2_studio_format::{Advise, AiStatus, Fix, Level, Problem};

use super::{Pending, Server};
use crate::features::change::{Checked, plan};
use crate::features::suggestions::key;
use crate::project::argv;
use crate::read;
use crate::run::tool::Done;
use crate::safety::token::Token;
use crate::studio::html::Html;
use crate::studio::ai::{Offer, View, part};

#[derive(Default)]
pub(super) struct Ai {
    status: Option<AiStatus>,
    answer: Option<Advise>,
    /// The files of the changes, as they were when the question was asked.
    checked: Checked,
    busy: bool,
    note: Option<String>,
    /// The region that the page holds.
    pub(super) shown: String,
}

impl Server {
    /// `what`: `--status`, `--show` or nothing, which asks the model.
    pub(super) fn run_advise(&mut self, what: Option<&'static str>, key: Option<Token>) {
        // Opening the page again must not stop a question that runs.
        if self.ai.busy {
            return;
        }
        let flavor = argv::flavor(&self.settings.flavor);
        let spec = argv::advise(&self.settings.target, flavor, what, key.is_some())
            .map(|args| self.spec(args));
        let Ok(Some(mut spec)) = spec else {
            return;
        };
        if let Some(key) = &key {
            spec.input = key.secret().as_bytes().to_vec();
        }
        if what != Some("--status") {
            self.ai.busy = true;
            self.ai.note = None;
        }
        self.advisor_program.give(spec);
        self.refresh_ai();
    }

    pub(super) fn advise_done(&mut self, done: &Done) {
        self.ai.busy = false;
        match read::answer::<Advise>(&done.out) {
            Ok(answer) => {
                self.ai.status = Some(answer.status.clone());
                self.ai.note.clone_from(&answer.error);
                // A question for the settings alone keeps the answer that is shown.
                let empty = answer.problems.is_empty() && answer.sent.is_none() && answer.error.is_none();
                if !empty {
                    self.keep_checked(&answer, done);
                    self.ai.answer = Some(answer);
                }
            }
            // An older `vector2` without the word: the rest of the page works.
            Err(refused) => self.ai.note = Some(self.refused("advise", &refused, done)),
        }
        self.refresh_ai();
    }

    /// The same gate as for every change: only the text that was looked at.
    fn keep_checked(&mut self, answer: &Advise, done: &Done) {
        let Some(root) = self.project.as_ref().map(|project| &project.root) else {
            return;
        };
        let changes: Vec<Problem> = answer
            .changes
            .iter()
            .map(|change| Problem {
                code: "ai.change".into(),
                level: Level::Info,
                text: change.title.clone(),
                at: change.at.clone(),
                fix: Some(Fix { text: change.title.clone(), edits: change.edits.clone() }),
                why: None,
                ideas: Vec::new(),
            })
            .collect();
        self.ai.checked = Checked::after(root, &changes, done.started);
    }

    fn offers(&self) -> Vec<Offer<'_>> {
        let (Some(project), Some(answer)) = (&self.project, &self.ai.answer) else {
            return Vec::new();
        };
        let offers = answer.changes.iter().map(|change| Offer {
            title: &change.title,
            files: plan(&project.root, &self.documents, &self.ai.checked, &change.edits),
        });
        offers.collect()
    }

    pub(super) fn ai_part(&self) -> Html {
        let chosen = self.ai.answer.as_ref().zip(self.advised.as_ref()).and_then(|(answer, id)| {
            let found = answer.problems.iter().find(|one| key(&one.problem) == *id)?;
            (!found.why.is_empty()).then_some((found.why.as_str(), found.ideas.as_slice()))
        });
        let view = View {
            status: self.ai.status.as_ref(),
            answer: self.ai.answer.as_ref(),
            chosen,
            offers: self.offers(),
            busy: self.ai.busy,
            note: self.ai.note.as_deref(),
        };
        part(&view)
    }

    pub(super) fn ai_ready(&self) -> bool {
        self.ai.status.as_ref().is_some_and(|status| status.configured)
    }

    /// The end of a question to the assistant: the tokens, a refusal and the changes.
    pub(super) fn chat_answered(&mut self, answer: Advise, done: &Done) {
        self.ai.status = Some(answer.status.clone());
        self.ai.note.clone_from(&answer.error);
        if answer.sent.is_none() {
            self.keep_checked(&answer, done);
            // The sent text of the chat is shown below the talk, not here.
            self.ai.answer = Some(answer);
        }
    }

    pub(super) fn apply_ai(&mut self, number: usize) {
        let files = self.offers().into_iter().nth(number).map(|offer| offer.files);
        match files {
            Some(Ok(files)) => {
                let asked = self.ask("v2/apply", json!({"label": "Vector2API AI change", "files": files}));
                self.pending.insert(asked, Pending::Applied);
            }
            Some(Err(blocked)) => self.show(blocked.text()),
            None => self.show("This change is not there any more."),
        }
    }
}
