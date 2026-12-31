//! The part "Slow code": `vector2 profiler` runs only when the button is
//! pressed, never two at once.

use std::thread;
use std::time::Duration;

use v2_studio_format::Place;

use crate::project::argv;
use crate::project::files::inside;
use crate::run::clean;
use crate::run::tool::{self, Done, Spec};
use crate::server::{Event, Server};
use crate::studio::inspect::slow::{Profile, view};

/// Ten seconds, and what the profiler gives its sampler on top.
const LIMIT: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(in crate::server) struct State {
    running: bool,
    last: Option<Result<Profile, String>>,
    /// Counts the projects, so a late answer of an old one is dropped.
    project: u64,
}

impl State {
    /// Another project or other settings: nothing that is known holds.
    pub(in crate::server) fn forget(&mut self) {
        *self = Self { running: self.running, project: self.project + 1, last: None };
    }
}

/// The line of `--json`, or why there is none. The sampler prints lines too.
fn parse(done: &Done) -> Result<Profile, String> {
    #[derive(serde::Deserialize)]
    struct Line {
        slow: Profile,
    }
    let answer = done.out.lines().rev().find(|line| line.starts_with("{\"slow\""));
    if let Some(line) = answer.and_then(|line| serde_json::from_str::<Line>(line).ok()) {
        return Ok(line.slow);
    }
    let said = format!("{}\n{}", done.out, done.errors);
    Err(if done.timed_out {
        "vector2 profiler took too long and was stopped.".into()
    } else if said.contains("needs the module profiler") {
        "The app does not use the module profiler. Run: vector2 install profiler".into()
    } else if said.contains("unknown word --json") {
        "This vector2 profiler cannot answer as JSON. Install a newer one.".into()
    } else {
        // The line of the error, not the help that follows it.
        let error = said.lines().find(|line| line.starts_with("error: "));
        let last = error.or_else(|| said.lines().rev().find(|line| !line.trim().is_empty()));
        clean::line(last.unwrap_or("vector2 profiler gave no answer."))
    })
}

impl Server {
    pub(super) fn inspect_slow(&self) -> String {
        let root = self.project.as_ref().map(|project| project.root.clone());
        let openable = |file: &str| root.as_ref().is_some_and(|root| inside(root, file).is_some());
        let state = &self.inspect.slow;
        view(state.running, state.last.as_ref(), openable).finish()
    }

    pub(in crate::server) fn inspect_look(&mut self) {
        if self.inspect.slow.running || !self.is_dev() {
            return;
        }
        let Some(spec) = self.spec(argv::profiler()) else {
            self.inspect.slow.last = Some(Err("No vector2 is found in this project.".into()));
            return self.show_inspect();
        };
        self.inspect.slow.running = true;
        self.look(spec);
        self.show_inspect();
    }

    fn look(&self, spec: Spec) {
        let (events, project) = (self.events.clone(), self.inspect.slow.project);
        thread::spawn(move || {
            let done = tool::to_end(&spec, LIMIT, &|| false);
            let done = done.unwrap_or_else(|error| Done { errors: error.to_string(), ..Done::default() });
            let _ = events.send(Event::Slow(project, parse(&done)));
        });
    }

    pub(in crate::server) fn slow_ran(&mut self, project: u64, ran: Result<Profile, String>) {
        self.inspect.slow.running = false;
        if project == self.inspect.slow.project {
            self.inspect.slow.last = Some(ran);
        }
        self.show_inspect();
    }

    /// The page gives only the row, never a path.
    pub(in crate::server) fn inspect_line(&mut self, number: usize) {
        let Some(Ok(profile)) = &self.inspect.slow.last else {
            return;
        };
        let Some(one) = profile.functions.get(number) else {
            return;
        };
        let at = Place { file: one.file.clone(), line: one.line, column: 1, end_column: 0 };
        if let Some(location) = self.location(&at) {
            self.effect(serde_json::json!({"kind": "goto", "location": location}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse;
    use crate::run::tool::Done;

    #[test]
    fn the_answer_is_the_json_line_and_an_error_says_why() {
        let out = "Captured 3 samples\n{\"slow\":{\"samples\":0,\"functions\":[]}}\n".into();
        assert!(parse(&Done { out, ..Done::default() }).is_ok_and(|one| one.samples == 0));
        let errors = "error: no running worker found here.\nvector2 profiler [--pid PID]\n  --pid x\n".into();
        let why = parse(&Done { errors, ..Done::default() }).expect_err("no line");
        assert!(why.contains("no running worker"), "{why}");
    }
}
