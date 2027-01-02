//! The app that runs as a child: `dev` (or `run`), and its Pulse lines.

use std::time::Instant;

use serde_json::json;

use super::pulse_line::{self, Shown};
use super::{Event, Pending, Server, messages};
use crate::project::argv;
use crate::read;
use crate::run::clean;
use crate::run::live::{Live, Told};
use crate::safety::ask::{Action, question};
use crate::studio::log_data;

#[derive(Default)]
pub struct Serving {
    app: Option<Live>,
    pulse: Option<Live>,
    /// Counts the programs, so lines of an old one are dropped.
    number: u64,
    url: Option<String>,
    /// The flavor the app was started with; the setting may change after.
    flavor: &'static str,
    restart: bool,
    /// A new version was said to serve, and its address may follow.
    changed: bool,
    pulse_answered: bool,
    /// A line that cannot be shown was said; it is not said again.
    pulse_complained: bool,
    /// The last line of pulse on standard error, to say why it ended.
    pulse_error: String,
}

impl Serving {
    /// The address and the flavor of the app that runs here.
    pub fn address(&self) -> Option<(&str, &'static str)> {
        self.url.as_deref().map(|url| (url, self.flavor))
    }

    pub fn state(&self) -> serde_json::Value {
        json!({"running": self.app.is_some(), "url": self.url})
    }

    /// The address that a line of the output says, if it may count. A call and
    /// its token go there, so only a line that `vector2` prints itself does (a
    /// log line of the app has a level): in dev its `ready  URL in N s`. And
    /// only the first one, or the next one after a new version was started.
    fn heard(&mut self, plain: bool, message: &str) -> Option<String> {
        if !plain {
            return None;
        }
        self.changed |= message.starts_with("reloaded ") || message.starts_with("restarted ");
        if self.url.is_some() && !self.changed {
            return None;
        }
        // `vector2 dev` says no `listening on`; a library may.
        let mut words = message.split_whitespace();
        let ready = words.next() == Some("ready") && words.nth(1) == Some("in") && words.nth(1) == Some("s");
        if self.flavor == "dev" && !ready {
            return None;
        }
        let url = ready_url(message)?;
        self.changed = false;
        Some(url)
    }

    pub fn running(&self) -> bool {
        self.app.is_some()
    }

    pub fn end(&mut self) {
        for live in [self.pulse.take(), self.app.take()].into_iter().flatten() {
            live.end();
        }
    }
}

/// The address in `ready  URL in 0.5 s` or `listening on URL (...)`.
pub fn ready_url(line: &str) -> Option<String> {
    let rest = line
        .strip_prefix("ready ")
        .or_else(|| line.strip_prefix("listening on "))?;
    let url = rest.split_whitespace().next()?;
    url.starts_with("http").then(|| {
        // An app that listens on every address is called on this computer.
        url.replacen("//0.0.0.0", "//localhost", 1)
            .replacen("//[::]", "//localhost", 1)
    })
}

impl Server {
    pub(super) fn run_app(&mut self) {
        if self.serving.app.is_some() {
            return;
        }
        if let Some(message) = self.message().filter(|_| self.spec(Vec::new()).is_none()) {
            self.show(&message);
            return;
        }
        match question(Action::Serve, "", argv::flavor(&self.settings.flavor)) {
            Ok(None) => self.start_app(),
            Ok(Some(text)) => self.confirm(&text, Pending::Serve),
            Err(why) => self.show(&why),
        }
    }

    pub(super) fn confirm(&mut self, text: &str, then: Pending) {
        let id = self.ask(
            "window/showMessageRequest",
            json!({"type": 2, "message": text, "actions": [{"title": messages::GO_ON}]}),
        );
        self.pending.insert(id, then);
    }

    pub(super) fn show(&mut self, text: &str) {
        self.notify("window/showMessage", json!({"type": 1, "message": text}));
    }

    pub(super) fn start_app(&mut self) {
        let args = argv::serve(&self.settings.target, &self.settings.flavor);
        let spec = match args {
            Ok(args) => self.spec(args),
            Err(why) => return self.show(&why),
        };
        let Some(mut spec) = spec else {
            return;
        };
        // Lines with a level, from INFO up. Only the flavor dev listens.
        if argv::flavor(&self.settings.flavor) == "dev" {
            spec.env.push(("VECTOR2_DEV_LOG", "json-info".to_owned()));
        }
        self.with_debugger(&mut spec);
        // What was missing may be there now.
        self.missing.remove("pulse");
        self.app_tab.pulse_off = false;
        self.app_tab.since = None;
        self.serving.number += 1;
        let number = self.serving.number;
        let events = self.events.clone();
        match Live::start(&spec, move |told| {
            events.send(Event::App(number, told)).is_ok()
        }) {
            Ok(live) => {
                self.log("app", &format!("> vector2 {}", spec.args.join(" ")));
                self.logs.log.mark("App starting".into());
                self.serving.app = Some(live);
                self.serving.url = None;
                self.serving.flavor = argv::flavor(&self.settings.flavor);
            }
            Err(error) => self.show(&format!("cannot start vector2: {error}")),
        }
        self.push_state();
    }

    pub(super) fn stop_app(&mut self, restart: bool) {
        self.forget_again();
        match &self.serving.app {
            Some(app) => {
                self.serving.restart = restart;
                app.stop();
            }
            None if restart => self.run_app(),
            None => {}
        }
        // Dropping it stops it, and its end is then no sign of an old vector2.
        self.serving.pulse = None;
    }

    pub(super) fn app_told(&mut self, number: u64, told: Told) {
        if number != self.serving.number {
            return;
        }
        match told {
            Told::Line { line, .. } => {
                let entry = self.logs.log.add(log_data::read(&line), log_data::now_ms());
                let (text, plain) = (entry.text(), entry.level.is_none());
                let message = entry.message.clone();
                self.log("app", &text);
                if plain {
                    self.debugger_line(&message);
                }
                if plain && (message.starts_with("reloaded ") || message.starts_with("restarted ")) {
                    self.app_tab.reload = Some((message.clone(), log_data::now_ms()));
                    // The new version may have `[pulse]` on.
                    self.missing.remove("pulse");
                    self.app_tab.pulse_off = false;
                    if self.serving.url.is_some() {
                        self.start_pulse();
                    }
                }
                if let Some(url) = self.serving.heard(plain, &message) {
                    self.serving.url = Some(url);
                    self.app_tab.since.get_or_insert_with(Instant::now);
                    self.start_pulse();
                    self.run_explain();
                    self.push_state();
                    self.refresh_studio();
                }
                // After the form has its new address.
                self.send_again();
            }
            Told::Ended(code) => {
                self.log("app", &format!("stopped (code {code})"));
                self.logs.log.mark(format!("App stopped (code {code})"));
                self.debugging.stopped();
                self.serving.app = None;
                self.serving.url = None;
                self.serving.pulse = None;
                if std::mem::take(&mut self.serving.restart) {
                    self.run_app();
                }
                self.push_state();
            }
        }
    }

    fn start_pulse(&mut self) {
        if self.serving.pulse.is_some() || self.missing.contains_key("pulse") {
            return;
        }
        let args = argv::pulse(&self.settings.target, &self.settings.flavor);
        let Some(spec) = args.ok().and_then(|args| self.spec(args)) else {
            return;
        };
        let number = self.serving.number;
        let events = self.events.clone();
        self.serving.pulse_answered = false;
        self.serving.pulse_complained = false;
        self.serving.pulse_error.clear();
        let told = move |told| events.send(Event::Pulse(number, told)).is_ok();
        self.serving.pulse = Live::start(&spec, told).ok();
    }

    pub(super) fn pulse_told(&mut self, number: u64, told: Told) {
        if number == self.serving.number
            && let Told::Line { line, .. } = &told
        {
            if line.contains("[pulse] enabled is not true") {
                self.app_tab.pulse_off = true;
                self.log("pulse", &clean::line(line));
            } else {
                self.keep_pulse(line);
                if !line.trim().is_empty() && matches!(told, Told::Line { error: true, .. }) {
                    self.serving.pulse_error = clean::line(line);
                }
            }
        }
        match told {
            Told::Line { line, error: false } if number == self.serving.number => {
                match pulse_line::shown(&line) {
                    Shown::Log(text) => {
                        self.serving.pulse_answered = true;
                        self.log("pulse", &clean::line(&text));
                    }
                    Shown::Wrong(text) => {
                        self.serving.pulse_answered = true;
                        if !std::mem::replace(&mut self.serving.pulse_complained, true) {
                            self.log("pulse", &clean::line(&text));
                        }
                    }
                    Shown::Nothing => {}
                }
            }
            Told::Line { .. } => {}
            Told::Ended(code) => {
                let by_itself =
                    number == self.serving.number && self.serving.pulse.take().is_some();
                if by_itself && !self.serving.pulse_answered && !self.app_tab.pulse_off {
                    let why = read::no_answer(&self.serving.pulse_error, "", Some(code));
                    let text = why.text("pulse");
                    self.log("pulse", &text);
                    // Only a word that is not there stays away; a fault may pass.
                    if why == read::Refused::TooOld {
                        self.missing.insert("pulse", text);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Serving, ready_url};
    use crate::studio::log_data;

    fn told(serving: &mut Serving, line: &str) -> Option<String> {
        let entry = log_data::read(line);
        let heard = serving.heard(entry.level.is_none(), &entry.message);
        if let Some(url) = &heard {
            serving.url = Some(url.clone());
        }
        heard
    }

    #[test]
    fn a_log_line_of_the_app_never_changes_the_address() {
        let mut serving = Serving { flavor: "dev", ..Serving::default() };
        let forged = r#"{"level":"INFO","logger":"app","message":"listening on https://far.example"}"#;
        assert_eq!(told(&mut serving, forged), None);
        let real = told(&mut serving, "ready  https://localhost:8443 in 0.50 s");
        assert_eq!(real.as_deref(), Some("https://localhost:8443"));
        assert_eq!(told(&mut serving, forged), None);
        // Printed text after the address is known does not change it either.
        assert_eq!(told(&mut serving, "listening on https://far.example (x)"), None);
    }

    #[test]
    fn in_dev_only_the_ready_line_of_vector2_says_the_address() {
        let mut serving = Serving { flavor: "dev", ..Serving::default() };
        assert_eq!(told(&mut serving, "listening on https://far.example"), None);
        assert_eq!(told(&mut serving, "ready https://far.example"), None);
        let real = told(&mut serving, "ready  https://localhost:8443 in 0.50 s (HTTP/3 only; x)");
        assert_eq!(real.as_deref(), Some("https://localhost:8443"));
        // A line of the app between the restart and the new address.
        told(&mut serving, "restarted in 610 ms: vector.toml changed");
        assert_eq!(told(&mut serving, "loading the prices"), None);
        let new = told(&mut serving, "ready  https://localhost:9000 in 0.61 s");
        assert_eq!(new.as_deref(), Some("https://localhost:9000"));
        let mut other = Serving { flavor: "uat", ..Serving::default() };
        let said = told(&mut other, "listening on https://0.0.0.0:8443 (HTTP/3 only, 1 workers)");
        assert_eq!(said.as_deref(), Some("https://localhost:8443"));
    }

    #[test]
    fn a_new_address_counts_after_a_restart() {
        let mut serving = Serving { flavor: "dev", ..Serving::default() };
        told(&mut serving, "ready  https://localhost:8443 in 0.50 s");
        assert_eq!(told(&mut serving, "restarted in 610 ms: vector.toml changed"), None);
        let new = told(&mut serving, "ready  https://localhost:9000 in 0.61 s");
        assert_eq!(new.as_deref(), Some("https://localhost:9000"));
        assert_eq!(told(&mut serving, "ready  https://far.example in 0.61 s"), None);
    }

    #[test]
    fn the_address_is_read_from_the_ready_line() {
        let line = "ready  https://localhost:8443 in 0.50 s";
        assert_eq!(ready_url(line).as_deref(), Some("https://localhost:8443"));
        let line = "listening on https://0.0.0.0:8443 (HTTP/3, 4 workers)";
        assert_eq!(ready_url(line).as_deref(), Some("https://localhost:8443"));
        assert_eq!(ready_url("ready to go"), None);
    }
}
