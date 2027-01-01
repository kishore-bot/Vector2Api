//! "Explain with AI", "Show what is sent" and Apply of a change of a model. All
//! the rules are in `vector2 advise`; this only starts it and shows its answer.
//! The key goes on standard input, never on the command line, and with the address the
//! editor keeps it for.

use serde_json::{Value, json};
use v2_studio_format::{Advise, AiStatus, Change, Fix, Level, Problem};

use super::{Pending, Server};
use crate::features::change::{Checked, plan};
use crate::features::suggestions::key;
use crate::project::argv;
use crate::read;
use crate::run::tool::Done;
use crate::safety::token::Token;
use crate::studio::html::Html;
use crate::studio::ai::{Offer, View, part};

/// A key of the editor and the address it was stored for.
pub(super) struct Bound {
    pub token: Token,
    address: String,
}

impl Bound {
    /// As `vector2` takes it: it compares the address with `vector.toml` before it sends.
    pub fn input(&self) -> String {
        format!("{}\n{}", self.token.secret(), self.address)
    }
}

/// What the editor handed over with a question. A key without an address, or for a
/// `vector2` that cannot compare it, stays here.
pub(super) fn bound(
    status: Option<&AiStatus>,
    key: Option<String>,
    address: Option<String>,
) -> Result<Option<Bound>, &'static str> {
    let Some(token) = key.and_then(Token::new) else {
        return Ok(None);
    };
    let Some(address) = address.filter(|one| !one.is_empty() && !one.contains(['\n', '\r'])) else {
        return Err("The key of the AI was stored without its address, so nothing was sent. Connect the AI again.");
    };
    if status.is_none_or(|status| status.address.is_empty()) {
        return Err("This vector2 cannot check where the key of the AI goes, so nothing was sent. Update vector2.");
    }
    Ok(Some(Bound { token, address }))
}

#[derive(Default)]
pub(super) struct Ai {
    status: Option<AiStatus>,
    answer: Option<Advise>,
    /// The files of the changes, as they were when the question was asked.
    checked: Checked,
    busy: bool,
    /// The change that is being checked after a click.
    checking: Option<Change>,
    note: Option<String>,
    /// The region that the page holds.
    pub(super) shown: String,
}

impl Ai {
    /// What was said about problems that are looked for anew. A question that runs
    /// goes on, and the talk of the assistant stays.
    pub(super) fn forget(&mut self) {
        if !self.busy {
            self.answer = None;
            self.checked = Checked::default();
            self.note = None;
        }
    }
}

impl Server {
    /// `what`: `--status`, `--allow`, `--forbid`, `--show` or nothing, which asks the model.
    pub(super) fn run_advise(&mut self, what: Option<&'static str>, key: Option<Bound>) {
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
            spec.input = key.input().into_bytes();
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
        if let Some(change) = self.ai.checking.take() {
            return self.change_checked(&change, done);
        }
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

    /// The key of a question, or the reason why it is not used.
    pub(super) fn keyed(&mut self, key: Option<String>, address: Option<String>) -> Option<Option<Bound>> {
        bound(self.ai.status.as_ref(), key, address)
            .map_err(|why| self.show(why))
            .ok()
    }

    /// Where the questions go now, for the editor to keep a key under.
    pub(super) fn ai_address(&self) -> Value {
        match self.ai.status.as_ref().filter(|status| !status.address.is_empty()) {
            Some(status) => json!({"address": status.address}),
            None => json!({"error": "No AI is named yet, or vector2 is too old. Choose an AI from the list."}),
        }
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

    pub(super) fn ai_open(&self) -> bool {
        self.ai.status.as_ref().is_some_and(|status| status.open)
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

    /// The click on "Check and apply": only now is the code of the change run.
    pub(super) fn apply_ai(&mut self, number: usize) {
        if self.ai.busy {
            return;
        }
        let shown = self.ai.answer.as_ref().and_then(|answer| answer.changes.get(number)).cloned();
        let may = self.offers().into_iter().nth(number).map(|offer| offer.files);
        let (change, blocked) = match (shown, may) {
            (Some(change), Some(Ok(_))) => (change, None),
            (Some(change), Some(Err(blocked))) => (change, Some(blocked.text())),
            _ => return self.show("This change is not there any more."),
        };
        if let Some(text) = blocked {
            return self.show(text);
        }
        let flavor = argv::flavor(&self.settings.flavor);
        let args = argv::check_change(&self.settings.target, flavor, number + 1);
        let Ok(Some(spec)) = args.map(|args| self.spec(args)) else {
            return;
        };
        self.ai.busy = true;
        self.ai.note = None;
        self.ai.checking = Some(change);
        self.advisor_program.give(spec);
        self.refresh_ai();
    }

    /// Applies it when the check passed for exactly the change that was shown,
    /// on the text that was looked at. Else nothing changes and the reason shows.
    fn change_checked(&mut self, shown: &Change, done: &Done) {
        let same = |a: &Change, b: &Change| serde_json::to_value(&a.edits).ok() == serde_json::to_value(&b.edits).ok();
        let why = match read::answer::<Advise>(&done.out) {
            Ok(answer) => match answer.changes.first() {
                Some(found) if found.checked && same(found, shown) => None,
                _ => Some(answer.error.unwrap_or_else(|| "it is not the change that was shown. Ask again".into())),
            },
            Err(refused) => Some(self.refused("advise", &refused, done)),
        };
        let files = match (why, &self.project) {
            (None, Some(project)) => plan(&project.root, &self.documents, &self.ai.checked, &shown.edits)
                .map_err(|blocked| blocked.text().to_owned()),
            (why, _) => Err(why.unwrap_or_else(|| "there is no project".into())),
        };
        match files {
            Ok(files) => {
                let asked = self.ask("v2/apply", json!({"label": "Vector2API AI change", "files": files}));
                self.pending.insert(asked, Pending::Applied);
            }
            Err(why) => self.ai.note = Some(format!("Nothing was applied: {why}")),
        }
        self.refresh_ai();
    }
}

#[cfg(test)]
mod tests {
    use v2_studio_format::{Advise, AiStatus};

    use super::{Ai, bound};

    #[test]
    fn a_reload_takes_the_explanation_of_the_old_problems_away() {
        let told = || Ai { answer: Some(Advise::default()), note: Some("old".into()), ..Ai::default() };
        let mut ai = told();
        ai.forget();
        assert!(ai.answer.is_none() && ai.note.is_none());
        // A question that runs is not touched: its answer is about to come.
        let mut ai = Ai { busy: true, ..told() };
        ai.forget();
        assert!(ai.answer.is_some());
    }

    #[test]
    fn a_key_leaves_only_with_the_address_it_was_stored_for() {
        let status = AiStatus { address: "https://b.example/v1".into(), ..AiStatus::default() };
        let text = |text: &str| Some(text.to_owned());
        // Also for another address: `vector2` compares it with vector.toml when it sends.
        let held = bound(Some(&status), text("sk"), text("https://a.example/v1")).unwrap().unwrap();
        assert_eq!(held.input(), "sk\nhttps://a.example/v1");
        assert!(bound(Some(&status), None, None).unwrap().is_none());
        assert!(bound(Some(&status), text(""), text("x")).unwrap().is_none());
        // Stored the old way, without an address.
        for address in [None, text(""), text("a\nb")] {
            let why = bound(Some(&status), text("sk"), address).err().unwrap();
            assert!(why.contains("Connect the AI again") && !why.contains("sk "), "{why}");
        }
        // A `vector2` that does not name its address does not compare either.
        for status in [None, Some(&AiStatus::default())] {
            assert!(bound(status, text("sk"), text("https://a.example/v1")).err().unwrap().contains("Update"));
        }
    }
}
