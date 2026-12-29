//! The part "Database": when `vector2 db rows` is run. Only on a click: a part
//! that was opened (with its first plain table), a table, a page, a tenant or
//! Refresh. Never two at once.

use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use serde::Deserialize;

use crate::project::argv;
use crate::run::clean;
use crate::run::tool::{self, Done, Spec};
use crate::server::{Event, Server};
use crate::studio::inspect::database::{Page, Shown, Table, view};

/// The longest one command may take.
const LIMIT: Duration = Duration::from_secs(60);
/// Numbers the commands, also over a new page or project.
static TICKETS: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Deserialize)]
pub enum Got {
    #[serde(rename = "tables")]
    Tables(Vec<Table>),
    #[serde(rename = "rows")]
    Rows(Page),
}

#[derive(Debug, Deserialize)]
struct Line {
    database: Got,
}

#[derive(Default)]
pub(in crate::server) struct State {
    /// The command that runs: its answer is the only one that is taken.
    running: Option<u64>,
    /// Something was asked that no command has read yet.
    wanted: bool,
    /// The running command read another project: its answer is dropped.
    stale: bool,
    /// The list of tables is read before the rows.
    relist: bool,
    tables: Option<Vec<Table>>,
    open: Option<String>,
    tenant: Option<String>,
    /// The key that the shown rows come after.
    after: Option<String>,
    personal: bool,
    rows: Option<Page>,
    trouble: Option<String>,
}

impl State {
    /// The part was opened: what is kept shows until it is read again.
    pub(in crate::server) fn open(&mut self) {
        self.wanted |= self.tables.is_none() && (self.running.is_none() || self.stale);
    }

    /// Another project or flavor: nothing that is known holds. A command that
    /// still runs stays known, so no second one starts beside it.
    pub(in crate::server) fn forget(&mut self) {
        let wanted = self.tables.is_some() || self.running.is_some();
        let running = self.running;
        *self = Self { running, stale: running.is_some(), wanted, ..Self::default() };
    }

    pub(super) fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// The open table has a tenant and none is chosen: there is nothing to read.
    fn needs_tenant(&self) -> bool {
        let table = self.tables.iter().flatten().find(|one| self.open.as_deref() == Some(&one.name));
        self.tenant.is_none() && table.is_some_and(|one| one.tenant.is_some())
    }

    /// One click of the page. An answer that runs is of the old choice.
    fn press(&mut self, what: &str, value: &str) {
        let has = |name: &str| self.tables.as_ref().is_some_and(|all| all.iter().any(|one| one.name == name));
        match what {
            "open" if has(value) => {
                (self.open, self.after, self.personal) = (Some(value.to_owned()), None, false);
            }
            "tenant" => {
                self.tenant = Some(value.trim().to_owned()).filter(|one| !one.is_empty());
                (self.after, self.personal) = (None, false);
            }
            "next" => match self.rows.as_ref().and_then(|page| page.next.clone()) {
                Some(next) => self.after = Some(next),
                None => return,
            },
            "first" => self.after = None,
            "personal" => self.personal = !self.personal,
            "refresh" => self.relist = true,
            _ => return,
        }
        // Old rows never stand under a new choice. A running command ends first.
        self.rows = None;
        self.wanted = self.relist || !self.needs_tenant();
    }

    fn take(&mut self, ticket: u64, got: Result<Got, String>) {
        if self.running != Some(ticket) {
            return;
        }
        self.running = None;
        // Something else was asked since: the next command reads that.
        if std::mem::take(&mut self.stale) || self.wanted {
            return;
        }
        match got {
            Ok(Got::Tables(tables)) => {
                self.open = self.open.take().filter(|open| tables.iter().any(|one| one.name == *open));
                // The first table opens by itself, when its rows may be shown at once.
                let plain = |one: &&Table| one.tenant.is_none() && !one.personal;
                self.open = self.open.take().or_else(|| tables.iter().find(plain).map(|one| one.name.clone()));
                (self.tables, self.trouble, self.relist) = (Some(tables), None, false);
                self.wanted = self.open.is_some() && !self.needs_tenant();
            }
            Ok(Got::Rows(page)) => (self.rows, self.trouble) = (Some(page), None),
            Err(why) => self.trouble = Some(why),
        }
    }

    /// Without a table, the list is read; with one, its rows.
    fn args(&self, target: &str) -> Result<Vec<String>, String> {
        let table = self.open.as_deref().filter(|_| self.tables.is_some() && !self.relist);
        argv::rows(target, table, self.tenant.as_deref(), self.after.as_deref(), self.personal)
    }
}

fn why(done: &Done) -> String {
    let said = format!("{}\n{}", done.errors, done.out);
    if done.timed_out {
        "vector2 db rows took too long and was stopped.".into()
    } else if said.contains("unknown migration action") {
        "This vector2 cannot show tables. Install a newer one.".into()
    } else {
        let last = said.lines().rev().find(|line| !line.trim().is_empty());
        clean::line(last.unwrap_or("vector2 db rows gave no answer."))
    }
}

fn parse(done: &Done) -> Result<Got, String> {
    let answer = done.out.lines().rev().find(|line| line.starts_with("{\"database\""));
    answer.and_then(|line| serde_json::from_str::<Line>(line).ok()).map(|line| line.database).ok_or_else(|| why(done))
}

fn run(spec: &Spec) -> Result<Got, String> {
    let done = tool::to_end(spec, LIMIT, &|| false);
    parse(&done.unwrap_or_else(|error| Done { errors: error.to_string(), ..Done::default() }))
}

impl Server {
    /// Starts the command that was asked for and gives the region.
    pub(super) fn inspect_database(&mut self) -> String {
        if self.inspect.database.wanted && !self.inspect.database.busy() && !self.inspect.jobs.busy() {
            self.start_database();
        }
        let state = &self.inspect.database;
        let shown = Shown {
            tables: state.tables.as_deref(),
            open: state.open.as_deref(),
            rows: state.rows.as_ref(),
            tenant: state.tenant.as_deref(),
            personal: state.personal,
            further: state.after.is_some(),
            trouble: state.trouble.as_deref(),
            reading: state.running.is_some(),
        };
        view(&shown).finish()
    }

    fn start_database(&mut self) {
        self.inspect.database.wanted = false;
        let args = self.inspect.database.args(&self.settings.target);
        let spec = args.as_ref().ok().and_then(|args| self.spec(args.clone()));
        let Some(spec) = spec else {
            let why = args.err().unwrap_or_else(|| "No vector2 is found in this project.".into());
            self.inspect.database.trouble = Some(why);
            return;
        };
        let ticket = TICKETS.fetch_add(1, Ordering::Relaxed);
        self.inspect.database.running = Some(ticket);
        let events = self.events.clone();
        thread::spawn(move || {
            let _ = events.send(Event::Database(ticket, run(&spec)));
        });
    }

    pub(in crate::server) fn database_ran(&mut self, ticket: u64, got: Result<Got, String>) {
        self.inspect.database.take(ticket, got);
        self.show_inspect();
    }

    pub(in crate::server) fn inspect_db(&mut self, what: &str, value: &str) {
        if self.is_dev() && self.tabs.is("inspect") {
            self.inspect.database.press(what, value);
            self.show_inspect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Got, State, parse};
    use crate::run::tool::Done;

    const TABLES: &str = r#"{"database":{"tables":[{"name":"orders","tenant":null,"personal":true,"columns":[],"indexes":[],"unique":[]}]}}"#;

    fn got(out: &str) -> Result<Got, String> {
        parse(&Done { out: out.into(), ..Done::default() })
    }

    #[test]
    fn the_first_table_opens_only_when_it_has_no_personal_data() {
        let mut state = State { running: Some(1), ..State::default() };
        state.take(1, got(TABLES));
        assert!(state.open.is_none() && !state.wanted, "personal");
        let mut state = State { running: Some(1), ..State::default() };
        state.take(1, got(&TABLES.replace("true", "false")));
        assert!(state.open.as_deref() == Some("orders") && state.wanted);
        let mut state = State { running: Some(1), ..State::default() };
        state.take(1, got(&TABLES.replace("true", "false").replace("\"tenant\":null", "\"tenant\":\"t\"")));
        assert!(state.open.is_none() && !state.wanted, "of a tenant");
    }

    #[test]
    fn one_command_at_a_time_and_the_answer_of_an_old_choice_is_dropped() {
        const ROWS: &str = r#"{"database":{"rows":{"table":"orders","columns":[],"rows":[],"next":null,"note":null}}}"#;
        let mut state = State { running: Some(1), ..State::default() };
        state.take(1, got(TABLES));
        assert!(state.tables.is_some() && !state.wanted);
        state.press("open", "users");
        assert!(state.open.is_none(), "not a listed table");
        state.press("open", "orders");
        state.press("personal", "");
        assert!(state.personal && state.wanted);
        state.running = Some(2);
        state.press("open", "orders");
        state.press("refresh", "");
        assert!(!state.personal && state.busy(), "the running command is still known");
        state.take(2, got(ROWS));
        assert!(state.rows.is_none() && state.wanted && !state.busy());
        assert!(state.args("app.py").is_ok_and(|args| !args.contains(&"orders".to_owned())), "the list first");
        state.running = Some(3);
        state.wanted = false;
        state.take(3, got(TABLES));
        assert!(state.wanted && state.args("app.py").is_ok_and(|args| args.contains(&"orders".to_owned())));
        state.running = Some(4);
        state.forget();
        assert!(state.busy() && state.tables.is_none());
        state.wanted = false;
        state.take(4, got(TABLES));
        assert!(state.tables.is_none() && !state.busy(), "of another project");
    }
}
