//! The talk with the assistant. It lives in this process only and is gone with
//! it. Each question is one run of `vector2 advise --talk-stdin`; Stop ends it.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use v2_studio_format::Advise;

use super::{Event, Server};
use crate::features::suggestions::key;
use crate::project::argv;
use crate::run::live::{Live, Told};
use crate::run::tool::Done;
use crate::safety::token::Token;
use crate::studio::chat::{controls, frame, live, talk};
use crate::studio::html::Html;

const MOST_TURNS: usize = 20;
const MOST_BYTES: usize = 64 * 1024;
const PATCH: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct Chat {
    turns: Vec<(String, String)>,
    /// The question that is answered now, and the answer so far.
    asked: Option<(String, String)>,
    /// What `Show what would be sent` gave.
    sent: Option<String>,
    program: Option<Live>,
    /// Tells the lines of a stopped program from the current one.
    number: u64,
    patched: Option<Instant>,
    started: Option<std::time::SystemTime>,
}

impl Chat {
    fn keep(&mut self, question: String, answer: String) {
        self.turns.push(("user".into(), question));
        self.turns.push(("assistant".into(), answer));
        let size = |turns: &[(String, String)]| turns.iter().map(|one| one.1.len()).sum::<usize>();
        while self.turns.len() > MOST_TURNS || (self.turns.len() > 2 && size(&self.turns) > MOST_BYTES) {
            self.turns.drain(..2);
        }
    }

    #[cfg(test)]
    pub(super) fn test_ask(&mut self, question: &str) -> u64 {
        self.number += 1;
        self.asked = Some((question.to_owned(), String::new()));
        self.number
    }

    #[cfg(test)]
    pub(super) fn turns(&self) -> &[(String, String)] {
        &self.turns
    }

    pub(super) fn running(&self) -> bool {
        self.asked.is_some()
    }
}

impl Server {
    /// `show`: print what would be sent, and send nothing.
    pub(super) fn chat_ask(&mut self, question: &str, show: bool, secret: Option<Token>) {
        let question = question.trim();
        if self.chat.running() || question.is_empty() || question.len() > 4000 {
            return;
        }
        let flavor = argv::flavor(&self.settings.flavor);
        let what = show.then_some("--show");
        let Ok(Some(mut spec)) = argv::talk(&self.settings.target, flavor, what).map(|args| self.spec(args)) else {
            return;
        };
        let talk = json!({
            "key": secret.as_ref().map(Token::secret),
            "talk": self.chat.turns,
            "question": question,
        });
        spec.input = talk.to_string().into_bytes();
        self.chat.number += 1;
        self.chat.sent = None;
        self.chat.asked = Some((question.to_owned(), String::new()));
        self.chat.started = Some(std::time::SystemTime::now());
        let (events, number) = (self.events.clone(), self.chat.number);
        match Live::start(&spec, move |told| events.send(Event::Chat(number, told)).is_ok()) {
            Ok(program) => self.chat.program = Some(program),
            Err(error) => {
                self.chat.asked = None;
                self.show(&format!("The assistant cannot be asked: {error}"));
            }
        }
        self.refresh_chat();
    }

    pub(super) fn chat_told(&mut self, number: u64, told: Told) {
        if number != self.chat.number || self.chat.asked.is_none() {
            return;
        }
        match told {
            Told::Line { error: false, line } => self.chat_line(&line),
            Told::Line { .. } => {}
            // The end without an answer line: it could not be started or it broke.
            Told::Ended(_) => self.chat_over("The assistant stopped without an answer. Run `vector2 advise --ask` in a terminal."),
        }
    }

    fn chat_line(&mut self, line: &str) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if let Some(piece) = value["piece"].as_str() {
            if let Some((_, answer)) = &mut self.chat.asked
                && answer.len() < MOST_BYTES
            {
                answer.push_str(piece);
            }
            // Not a patch for each word: the page would only redraw.
            if self.chat.patched.is_none_or(|at| at.elapsed() >= PATCH) {
                self.chat.patched = Some(Instant::now());
                let html = live(self.chat.asked.as_ref(), None);
                self.notify("v2/studio/patch", json!({"region": "live", "html": html.finish()}));
            }
            return;
        }
        let Ok(answer) = serde_json::from_value::<Advise>(value) else {
            return;
        };
        let Some((question, _)) = self.chat.asked.take() else {
            return;
        };
        self.chat.program = None;
        if let Some(sent) = &answer.sent {
            self.chat.sent = Some(sent.clone());
        } else if !answer.answer.is_empty() {
            self.chat.keep(question, answer.answer.clone());
        }
        let done = Done {
            started: self.chat.started,
            ..Done::default()
        };
        self.chat_answered(answer, &done);
        self.refresh_chat();
    }

    /// Ends a question that has no answer line; what came stays in the talk.
    fn chat_over(&mut self, note: &str) {
        self.chat.program = None;
        if let Some((question, answer)) = self.chat.asked.take() {
            if !answer.is_empty() {
                self.chat.keep(question, format!("{answer}\n\n(stopped here)"));
            }
            if !note.is_empty() {
                self.show(note);
            }
        }
        self.refresh_chat();
    }

    pub(super) fn chat_stop(&mut self) {
        if let Some(program) = &self.chat.program {
            program.stop();
        }
        self.chat_over("");
    }

    pub(super) fn chat_new(&mut self) {
        if !self.chat.running() {
            self.chat.turns.clear();
            self.chat.sent = None;
            self.refresh_chat();
        }
    }

    fn chat_controls(&self) -> Html {
        let ready = self.ai_ready();
        let chosen = self.advised.as_ref().and_then(|id| {
            let problem = self.problems.iter().find(|one| key(one) == *id)?;
            let at = problem.at.as_ref().map(|at| format!(" at {}:{}", at.file, at.line));
            Some(format!("{}{}", problem.code, at.unwrap_or_default()))
        });
        controls(ready, self.chat.running(), chosen.as_deref())
    }

    /// The whole column, for the page when it opens.
    pub(super) fn assistant(&mut self) -> String {
        let mut top = self.ai_part();
        top.add(&self.chat_controls());
        self.ai.shown = top.clone().finish();
        frame(&top, &talk(&self.chat.turns), &live(self.chat.asked.as_ref(), self.chat.sent.as_deref()))
    }

    pub(super) fn refresh_ai(&mut self) {
        let mut top = self.ai_part();
        top.add(&self.chat_controls());
        let now = top.finish();
        if now != self.ai.shown {
            self.notify("v2/studio/patch", json!({"region": "ai", "html": now}));
            self.ai.shown = now;
        }
    }

    fn refresh_chat(&mut self) {
        let parts = [
            ("talk", talk(&self.chat.turns)),
            ("live", live(self.chat.asked.as_ref(), self.chat.sent.as_deref())),
        ];
        for (region, html) in parts {
            self.notify("v2/studio/patch", json!({"region": region, "html": html.finish()}));
        }
        self.refresh_ai();
    }
}
