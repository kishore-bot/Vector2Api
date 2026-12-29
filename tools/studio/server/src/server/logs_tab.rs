//! The tab "Logs": the filter, what the page holds and the buttons.

use serde_json::json;

use super::Server;
use crate::studio::log_data::{Entry, Log, MOST_LINES, now_ms};
use crate::studio::log_query::Query;
use crate::studio::log_view::{history, rows};

const MOST_QUERIES: usize = 10;
/// Less than what the box of the assistant takes.
const MOST_QUESTION: usize = 3800;

#[derive(Default)]
pub(super) struct LogsTab {
    pub log: Log,
    query: Query,
    text: String,
    paused: bool,
    /// The newest line that the page holds. `None`: the page holds nothing.
    pub sent: Option<u64>,
    queries: Vec<String>,
}

/// The question about a failed line. It is put into the box, not sent.
fn question(one: &Entry) -> String {
    let head = "Why did this happen in my app, and how do I fix it?\n";
    let text = one.text();
    let room = MOST_QUESTION - head.len();
    // The end of a traceback says what went wrong.
    let mut from = text.len().saturating_sub(room);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    format!("{head}{}", &text[from..])
}

impl Server {
    /// A new page starts with an empty box and follows the lines.
    pub(super) fn reset_logs(&mut self) {
        self.logs.query = Query::default();
        self.logs.text.clear();
        self.logs.paused = false;
        self.app_tab.paused = false;
        // A running `db rows` stays known, so no second one starts beside it.
        let database = std::mem::take(&mut self.inspect.database);
        self.inspect = Default::default();
        self.inspect.database = database;
    }

    fn note(&mut self, text: &str) {
        let mut html = crate::studio::html::Html::new();
        html.text(text);
        self.notify("v2/studio/patch", json!({"region": "lognote", "html": html.finish()}));
    }

    /// Appends what is new; puts the whole list in when the page holds nothing
    /// or lines between are gone.
    pub(super) fn show_logs(&mut self) {
        if !self.tabs.is("logs") {
            return;
        }
        match self.logs.sent {
            Some(sent) if !self.logs.log.lost_after(sent) => {
                if self.logs.paused || sent == self.logs.log.last() {
                    return;
                }
                let now = now_ms();
                let new: Vec<_> = self.logs.log.after(sent).filter(|one| self.logs.query.matches(one, now)).collect();
                let html = (!new.is_empty()).then(|| rows(new.into_iter()));
                self.logs.sent = Some(self.logs.log.last());
                if let Some(html) = html {
                    let patch = json!({"append": "loglines", "html": html, "limit": MOST_LINES});
                    self.notify("v2/studio/patch", patch);
                }
            }
            // Paused: the list stays as it is until the reader asks.
            Some(_) if self.logs.paused => {}
            _ => self.all_logs(),
        }
    }

    fn all_logs(&mut self) {
        let now = now_ms();
        let html = rows(self.logs.log.after(0).filter(|one| self.logs.query.matches(one, now)));
        self.logs.sent = Some(self.logs.log.last());
        self.notify("v2/studio/patch", json!({"region": "loglines", "html": html, "follow": true}));
        let queries = history(&self.logs.queries);
        self.notify("v2/studio/patch", json!({"region": "queries", "html": queries}));
    }

    /// `keep`: the reader finished typing.
    pub(super) fn log_query(&mut self, text: &str, keep: bool) {
        let text = text.trim();
        match Query::parse(text) {
            Ok(query) => {
                if keep && !text.is_empty() {
                    self.logs.queries.retain(|one| one != text);
                    self.logs.queries.insert(0, text.to_owned());
                    self.logs.queries.truncate(MOST_QUERIES);
                    let queries = history(&self.logs.queries);
                    self.notify("v2/studio/patch", json!({"region": "queries", "html": queries}));
                }
                if text != self.logs.text {
                    self.logs.query = query;
                    text.clone_into(&mut self.logs.text);
                    self.note("");
                    self.all_logs();
                }
            }
            // The list stays as it is while the query has a mistake.
            Err(why) => self.note(&why),
        }
    }

    pub(super) fn log_pause(&mut self) {
        self.logs.paused = !self.logs.paused;
        let note = if self.logs.paused { "Paused. The lines are still kept." } else { "" };
        self.note(note);
        self.show_logs();
    }

    pub(super) fn log_clear(&mut self) {
        self.logs.log.clear();
        self.all_logs();
    }

    pub(super) fn log_copy(&mut self) {
        let now = now_ms();
        let seen = self.logs.log.after(0).filter(|one| self.logs.query.matches(one, now));
        let text: Vec<String> = seen.map(Entry::text).collect();
        let message = format!("Copied {} lines.", text.len());
        self.effect(json!({"kind": "clipboard", "text": text.join("\n"), "message": message}));
    }

    /// Opens the assistant with the question filled in. The reader sends it, and
    /// what goes out is redacted as every question is.
    pub(super) fn log_ask(&mut self, number: u64) {
        let Some(text) = self.logs.log.get(number).map(question) else {
            return self.note("That line is not kept any more.");
        };
        self.chose_tab("advisor");
        let connect = (!self.ai_ready()).then_some("ai_connect");
        let patch = json!({"tab": "advisor", "fill": "question", "value": text, "focus_key": connect});
        self.notify("v2/studio/patch", patch);
    }

    /// From a request of the tab "App" to its lines.
    pub(super) fn log_of_request(&mut self, id: &str) {
        let query = format!("request:{id}");
        self.chose_tab("logs");
        self.notify("v2/studio/patch", json!({"tab": "logs", "fill": "query", "value": query}));
        self.log_query(&query, true);
    }
}
