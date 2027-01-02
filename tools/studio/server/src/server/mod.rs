//! The server: one loop, fed by the editor, by short commands and by the
//! programs that run on. Only this thread writes to the editor.

mod advice;
mod ai;
mod chat;
#[cfg(test)]
mod chat_tests;
mod agents;
mod app_tab;
mod client;
mod commands;
mod connect;
mod debugging;
mod format;
mod inspect;
mod logs_tab;
mod messages;
mod project;
mod pulse_line;
mod serving;
mod settings;
mod studio;
mod tabs;
mod views;
#[cfg(test)]
mod views_tests;

use std::collections::{HashMap, HashSet};
use std::io::{self, BufReader, Write};
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use v2_studio_format::{Explain, Problem};

use crate::features::change::Checked;
use crate::lsp::documents::Documents;
use crate::lsp::frame;
use crate::lsp::message::{self, Incoming};
use crate::project::Project;
use crate::run::live::Told;
use crate::run::tool::{self, Done, Spec};
use crate::run::worker::Worker;
use crate::safety::token::Token;

use self::serving::Serving;
use self::settings::Settings;

pub enum Event {
    Client(Incoming),
    Gone,
    Version(Done),
    Checked(Done),
    Explained(Done),
    Advised(Done),
    /// The number tells a stopped question from the current one.
    Chat(u64, Told),
    /// The answer of a call, and the route it was for.
    Called(Done, Option<Token>, String),
    /// A round of `vector2 jobs`, and of which project.
    Jobs(u64, inspect::jobs::Ran),
    Slow(u64, Result<crate::studio::inspect::slow::Profile, String>),
    Database(u64, Result<inspect::database::Got, String>),
    /// The number tells an old program from the current one.
    App(u64, Told),
    Pulse(u64, Told),
    /// Look at the open tab again.
    Tick,
    FormatProbe(Done),
    FormattedAll(Done),
    /// The id of the question, the address, the text that was sent.
    Formatted(Value, String, String, Done),
}

/// What waits for the answer to a question.
pub enum Pending {
    Serve,
    Call(Spec, Option<Token>, String),
    /// The reason to ignore the problem with this key.
    Reason(String),
    /// Whether the editor made the change.
    Applied,
}

pub struct Server {
    out: Box<dyn Write>,
    events: SyncSender<Event>,
    folders: Vec<std::path::PathBuf>,
    settings: Settings,
    project: Option<Project>,
    documents: Documents,
    version: String,
    explain: Option<Explain>,
    /// Why the last `explain` gave nothing.
    failure: Option<String>,
    problems: Vec<Problem>,
    /// The files of the problems, as the check saw them.
    checked: Checked,
    /// Why the problems are not known.
    check_note: Option<String>,
    /// The problem that "Advisor" shows.
    advised: Option<String>,
    /// The two regions of "Advisor" that the page holds.
    shown_advice: (String, String),
    /// `vector2 format` of the whole project runs.
    formatting: bool,
    /// Formats one file at a time.
    formatter: SyncSender<format::Job>,
    /// Addresses with offers whose open text is not saved.
    unsaved: HashSet<String>,
    /// Addresses that hold diagnostics now.
    marked: HashSet<String>,
    /// Words this `vector2` does not have, with the text for the developer.
    missing: HashMap<&'static str, String>,
    serving: Serving,
    debugging: debugging::Debugging,
    agents: agents::AgentsTab,
    tabs: tabs::Tabs,
    app_tab: app_tab::AppTab,
    logs: logs_tab::LogsTab,
    inspect: inspect::InspectTab,
    pending: HashMap<u64, Pending>,
    next_id: u64,
    selected: Option<String>,
    filter: String,
    /// The form the page holds.
    shown_form: String,
    checker: Worker<Spec>,
    ai: ai::Ai,
    chat: chat::Chat,
    /// Runs `advise`; a model may take minutes.
    advisor_program: Worker<Spec>,
    explainer: Worker<Spec>,
    /// The last value: how many seconds it may take.
    caller: Worker<(Spec, Option<Token>, String, u64)>,
}

fn worker(events: SyncSender<Event>, limit: u64, done: fn(Done) -> Event) -> Worker<Spec> {
    Worker::new(move |spec: Spec, old: &dyn Fn() -> bool| {
        let result = tool::to_end(&spec, Duration::from_secs(limit), old);
        let result = result.unwrap_or_else(|error| Done {
            errors: error.to_string(),
            ..Done::default()
        });
        if !result.dropped {
            let _ = events.send(done(result));
        }
    })
}

impl Server {
    fn new(out: Box<dyn Write>, events: SyncSender<Event>) -> Self {
        let called = events.clone();
        let caller = Worker::new(
            move |(spec, token, route, limit): (Spec, Option<Token>, String, u64), old: &dyn Fn() -> bool| {
                let result = tool::to_end(&spec, Duration::from_secs(limit), old);
                let result = result.unwrap_or_else(|error| Done {
                    errors: error.to_string(),
                    ..Done::default()
                });
                if !result.dropped {
                    let _ = called.send(Event::Called(result, token, route));
                }
            },
        );
        Self {
            formatter: format::formatter(events.clone()),
            checker: worker(events.clone(), 120, Event::Checked),
            explainer: worker(events.clone(), 120, Event::Explained),
            ai: ai::Ai::default(),
            chat: chat::Chat::default(),
            // Longer than two tries of the longest time limit and the checks of its changes.
            advisor_program: worker(events.clone(), 1800, Event::Advised),
            caller,
            out,
            events,
            folders: Vec::new(),
            settings: Settings::default(),
            project: None,
            documents: Documents::default(),
            version: String::new(),
            explain: None,
            failure: None,
            problems: Vec::new(),
            checked: Checked::default(),
            check_note: Some("Not checked yet.".into()),
            advised: None,
            shown_advice: Default::default(),
            formatting: false,
            unsaved: HashSet::new(),
            marked: HashSet::new(),
            missing: HashMap::new(),
            serving: Serving::default(),
            debugging: Default::default(),
            agents: Default::default(),
            tabs: Default::default(),
            app_tab: Default::default(),
            logs: Default::default(),
            inspect: Default::default(),
            pending: HashMap::new(),
            next_id: 0,
            selected: None,
            filter: String::new(),
            shown_form: String::new(),
        }
    }

    /// A lost editor shows as the end of its input, so a failed write is not
    /// handled here.
    fn send(&mut self, message: &Value) {
        let _ = frame::write(&mut self.out, message.to_string().as_bytes());
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&message::notification(method, params));
    }

    /// A request to the editor. Gives its id.
    fn ask(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let request = message::request(self.next_id, method, params);
        self.send(&request);
        self.next_id
    }

    fn log(&mut self, channel: &str, line: &str) {
        self.notify("v2/log", json!({"channel": channel, "line": line}));
    }

    /// Gives false when the editor asked to end.
    fn handle(&mut self, event: Event) -> bool {
        match event {
            Event::Client(incoming) => return self.client(incoming),
            Event::Gone => return false,
            Event::Version(done) => self.version_done(&done),
            Event::Checked(done) => self.checked(&done),
            Event::Explained(done) => self.explained(&done),
            Event::Advised(done) => self.advise_done(&done),
            Event::Chat(number, told) => self.chat_told(number, told),
            Event::Called(done, token, route) => self.called(&done, token.as_ref(), &route),
            Event::Jobs(project, ran) => self.jobs_ran(project, ran),
            Event::Slow(project, ran) => self.slow_ran(project, ran),
            Event::Database(ticket, got) => self.database_ran(ticket, got),
            Event::App(number, told) => self.app_told(number, told),
            Event::Pulse(number, told) => self.pulse_told(number, told),
            Event::Tick => self.tick(),
            Event::FormatProbe(done) => self.format_probed(&done),
            Event::FormattedAll(done) => self.formatted_all(&done),
            Event::Formatted(id, address, input, done) => {
                self.formatted(id, &address, &input, &done);
            }
        }
        true
    }
}

pub fn serve() -> i32 {
    // Bounded: a program that writes fast waits for the editor.
    let (events, waiting) = mpsc::sync_channel(512);
    let reader = events.clone();
    thread::spawn(move || {
        let mut input = BufReader::new(io::stdin());
        while let Ok(Some(body)) = frame::read(&mut input) {
            // A body that is not a message is skipped: the framing still holds.
            if let Ok(incoming) = serde_json::from_slice(&body)
                && reader.send(Event::Client(incoming)).is_err()
            {
                return;
            }
        }
        let _ = reader.send(Event::Gone);
    });
    let mut server = Server::new(Box::new(io::stdout()), events);
    while let Ok(event) = waiting.recv() {
        if !server.handle(event) {
            break;
        }
    }
    server.serving.end();
    0
}
