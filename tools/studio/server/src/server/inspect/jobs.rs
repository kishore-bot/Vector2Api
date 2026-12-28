//! The part "Jobs": when `vector2 jobs` is run. Each call loads the app, so
//! never two run at once.

use std::thread;
use std::time::{Duration, Instant};

use crate::project::argv;
use crate::run::clean;
use crate::run::tool::{self, Done, Spec};
use crate::server::{Event, Server};
use crate::studio::inspect::jobs::{Jobs, Listing, view};

const EVERY: Duration = Duration::from_secs(5);
/// The longest one command may take.
const LIMIT: Duration = Duration::from_secs(60);
const NOT_USED: &str = "The app does not use the module jobs. Run: vector2 install jobs";

/// What the commands of one round gave.
pub enum Ran {
    Listed(Result<Listing, String>),
    /// The words of `retry` or `drop`.
    Changed(String),
}

#[derive(Default)]
pub(in crate::server) struct State {
    running: bool,
    /// When the last list came. `None`: read now.
    read: Option<Instant>,
    /// Refresh was asked while a command ran.
    again: bool,
    /// The button that waits for the running command: what, id.
    next: Option<(&'static str, String)>,
    list: Option<Listing>,
    said: Option<String>,
    trouble: Option<String>,
    /// The module is not used: only Refresh reads again.
    unused: bool,
    /// Counts the projects, so a late answer of an old one is dropped.
    project: u64,
}

impl State {
    fn due(&self, held: bool) -> bool {
        !self.running && self.read.is_none_or(|read| !held && !self.unused && read.elapsed() >= EVERY)
    }

    /// The part was opened: what is kept shows until the new list is there.
    pub(in crate::server) fn open(&mut self) {
        (self.read, self.unused, self.again) = (None, false, self.running);
    }

    /// Another project or other settings: nothing that is known holds.
    pub(in crate::server) fn forget(&mut self) {
        *self = Self { running: self.running, project: self.project + 1, ..Self::default() };
    }

    pub(super) fn busy(&self) -> bool {
        self.running
    }

    fn take(&mut self, ran: Ran) {
        self.running = false;
        match ran {
            Ran::Listed(listed) => {
                self.read = (!std::mem::take(&mut self.again)).then(Instant::now);
                self.unused = listed.as_ref().is_err_and(|why| why == NOT_USED);
                match listed {
                    Ok(list) => (self.list, self.trouble) = (Some(list), None),
                    Err(why) => self.trouble = Some(why),
                }
            }
            Ran::Changed(words) => (self.said, self.read) = (Some(words), None),
        }
    }

    /// Only a job that is listed as failed can be run again or removed.
    fn press(&mut self, what: &str, id: &str) {
        let what = match what {
            "retry" => "retry",
            "drop" => "drop",
            _ => return,
        };
        if self.list.as_ref().is_some_and(|list| list.failed.iter().any(|job| job.id == id)) {
            self.next = Some((what, id.to_owned()));
        }
    }
}

/// Why a command gave nothing that can be used.
fn why(done: &Done) -> String {
    let said = format!("{}\n{}", done.errors, done.out);
    if done.timed_out {
        "vector2 jobs took too long and was stopped.".into()
    } else if said.contains("vector2 jobs needs ") {
        NOT_USED.into()
    } else if said.contains("vector2 jobs run [--workers N]") {
        "This vector2 cannot list jobs as JSON. Install a newer one.".into()
    } else {
        let last = said.lines().rev().find(|line| !line.trim().is_empty());
        clean::line(last.unwrap_or("vector2 jobs gave no answer."))
    }
}

fn parse(done: &Done) -> Result<Jobs, String> {
    let answer = done.out.lines().rev().find(|line| line.starts_with("{\"jobs\""));
    answer.and_then(|line| serde_json::from_str(line).ok()).ok_or_else(|| why(done))
}

fn run(spec: &Spec) -> Done {
    let done = tool::to_end(spec, LIMIT, &|| false);
    done.unwrap_or_else(|error| Done { errors: error.to_string(), ..Done::default() })
}

impl Server {
    /// Starts the next command, when one is due, and gives the region.
    pub(super) fn inspect_jobs(&mut self) -> String {
        let held = self.inspect.requests.paused;
        let state = &self.inspect.jobs;
        if !state.running && !self.inspect.database.busy() && (state.next.is_some() || state.due(held)) {
            self.start_jobs();
        }
        let state = &self.inspect.jobs;
        view(state.list.as_ref(), state.said.as_deref(), state.trouble.as_deref()).finish()
    }

    fn start_jobs(&mut self) {
        let target = self.settings.target.clone();
        let change = self.inspect.jobs.next.take();
        let args = match &change {
            Some((what, id)) => argv::job(&target, what, id).map(|one| vec![one]),
            None => argv::jobs(&target, "list").and_then(|list| Ok(vec![list, argv::jobs(&target, "dead")?])),
        };
        let specs: Option<Vec<Spec>> =
            args.as_ref().ok().and_then(|all| all.iter().map(|one| self.spec(one.clone())).collect());
        let Some(specs) = specs else {
            self.inspect.jobs.read = Some(Instant::now());
            self.inspect.jobs.trouble = Some(args.err().unwrap_or_else(|| "No vector2 is found in this project.".into()));
            return;
        };
        self.inspect.jobs.running = true;
        let (events, project) = (self.events.clone(), self.inspect.jobs.project);
        thread::spawn(move || {
            let ran = match (change, specs.as_slice()) {
                (Some(_), [one]) => {
                    let done = run(one);
                    Ran::Changed(if done.code == Some(0) { clean::line(done.out.trim()) } else { why(&done) })
                }
                (_, [list, dead]) => Ran::Listed(parse(&run(list)).and_then(|open| {
                    Ok(Listing { open: open.jobs, failed: parse(&run(dead))?.jobs })
                })),
                _ => return,
            };
            let _ = events.send(Event::Jobs(project, ran));
        });
    }

    pub(in crate::server) fn jobs_ran(&mut self, project: u64, ran: Ran) {
        if project == self.inspect.jobs.project {
            self.inspect.jobs.take(ran);
        } else {
            self.inspect.jobs.running = false;
        }
        self.show_inspect();
    }

    pub(in crate::server) fn inspect_refresh(&mut self) {
        let state = &mut self.inspect.jobs;
        (state.read, state.said, state.unused) = (None, None, false);
        state.again = state.running;
        self.show_inspect();
    }

    pub(in crate::server) fn inspect_job(&mut self, what: &str, id: &str) {
        if self.is_dev() {
            self.inspect.jobs.press(what, id);
            self.show_inspect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Listing, NOT_USED, Ran, State, parse, why};
    use crate::run::tool::Done;
    use crate::studio::inspect::jobs::Job;

    #[test]
    fn never_two_at_once_and_only_refresh_reads_an_unused_module() {
        let mut state = State::default();
        assert!(state.due(false));
        state.running = true;
        assert!(!state.due(false));
        state.take(Ran::Listed(Err(NOT_USED.into())));
        assert!(!state.due(false) && state.unused);
    }

    #[test]
    fn only_a_failed_job_can_be_changed() {
        let (id, name, state) = ("d1".into(), "a".into(), "dead".into());
        let job = Job { id, name, state, tries: 1, left: 0, next: None, error: None };
        let mut state = State { list: Some(Listing { open: Vec::new(), failed: vec![job] }), ..State::default() };
        state.press("drop", "w1");
        state.press("run", "d1");
        assert!(state.next.is_none());
        state.press("retry", "d1");
        assert_eq!(state.next, Some(("retry", "d1".to_owned())));
    }

    #[test]
    fn the_answer_is_the_json_line_and_other_output_says_why() {
        let done = Done { out: "start\n{\"jobs\":[]}\n".into(), ..Done::default() };
        assert!(parse(&done).is_ok_and(|one| one.jobs.is_empty()));
        let done = Done { errors: "vector2 jobs needs a queue. Run: vector2 install jobs\n".into(), ..Done::default() };
        assert_eq!(why(&done), NOT_USED);
    }
}
