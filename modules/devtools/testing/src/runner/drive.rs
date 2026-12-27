//! The run: start the app, call each route case by case, and repeat every
//! finding alone on a new database.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::databases::{self, File};
use crate::judge::{self, Kind};
use crate::maker::Plan;

use super::Options;
use super::report::{Finding, Repeat, Report};
use super::worker::{Heard, Start, Worker};

/// How long the parent waits.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub answer: Duration,
    pub start: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self { answer: Duration::from_secs(10), start: Duration::from_secs(60) }
    }
}

#[derive(Deserialize)]
struct Ready {
    files: Vec<String>,
    routes: Vec<Route>,
    #[serde(default)]
    sessions: Vec<String>,
}

#[derive(Deserialize)]
struct Route {
    number: i64,
    name: String,
    method: String,
    path: String,
    stream: bool,
    public: bool,
    allow: Option<String>,
    input: String,
    output: Option<String>,
}

impl Route {
    fn label(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

/// One answer, or why there is none.
enum Outcome {
    Answer(i64, String),
    Kind(Kind),
    NotRun(String),
}

struct Run<'a> {
    start: &'a Start<'a>,
    limits: Limits,
    worker: Option<Worker>,
    permissions: Vec<String>,
    /// The database files that the app's process made.
    files: Vec<File>,
}

impl Run<'_> {
    fn open(&mut self, new: bool) -> Result<Ready, String> {
        // The old process ends first: it holds the database.
        self.worker = None;
        let mut worker = Worker::start((self.start)(new))?;
        let mut message = match worker.hear(self.limits.start) {
            Heard::Line(message) => message,
            Heard::Silent => return Err("the app did not start in time".to_owned()),
            Heard::Gone => return Err("the app ended while it started. Run it with --route and --case 0".to_owned()),
        };
        if let Some(why) = message["fail"].as_str() {
            return Err(why.to_owned());
        }
        let ready: Ready = serde_json::from_value(message["ready"].take())
            .map_err(|error| format!("the app's process answered in an unknown form: {error}"))?;
        self.files = ready.files.iter().map(|path| File { entry: String::new(), path: path.into() }).collect();
        self.worker = Some(worker);
        Ok(ready)
    }

    fn call(&mut self, route: &Route, input: &[u8], caller: bool) -> Result<Outcome, String> {
        if self.worker.is_none() {
            self.open(false)?;
        }
        let Some(worker) = self.worker.as_mut() else { return Err("the app is not running".to_owned()) };
        let permissions = caller.then_some(&self.permissions);
        let input = String::from_utf8_lossy(input);
        worker.send(json!({ "number": route.number, "input": input, "permissions": permissions }).to_string());
        let outcome = match worker.hear(self.limits.answer) {
            Heard::Line(message) => match (message["status"].as_i64(), message["body"].as_str()) {
                (Some(status), Some(body)) => return Ok(Outcome::Answer(status, body.to_owned())),
                _ => return Ok(Outcome::NotRun(message["fail"].as_str().unwrap_or("no status").to_owned())),
            },
            Heard::Silent => Outcome::Kind(Kind::NoAnswer),
            Heard::Gone => Outcome::Kind(Kind::Crash),
        };
        // It hangs or is gone: the next call starts a new one.
        self.worker = None;
        Ok(outcome)
    }
}

impl Drop for Run<'_> {
    /// The database files of the run go with it.
    fn drop(&mut self) {
        self.worker = None;
        if let Err(error) = databases::remove(&self.files) {
            eprintln!("error: {}", error.message());
        }
    }
}

/// What a case shows. `output` is the declared type of the answer.
fn judged(outcome: &Outcome, caller: bool, output: Option<&Value>) -> Option<Kind> {
    match outcome {
        Outcome::Kind(kind) => Some(kind.clone()),
        Outcome::Answer(status @ 200..300, _) if !caller => Some(Kind::Open(*status)),
        Outcome::Answer(status, body) => judge::answer(*status, body, output),
        Outcome::NotRun(_) => None,
    }
}

/// Calls every route of the app that `start` runs.
///
/// # Errors
/// The app does not start, or no route has the name of `--route`.
pub fn run(options: &Options, limits: Limits, start: &Start<'_>) -> Result<Report, String> {
    let mut run = Run { start, limits, worker: None, permissions: Vec::new(), files: Vec::new() };
    let ready = run.open(true)?;
    let permissions: BTreeSet<&String> = ready.routes.iter().filter_map(|one| one.allow.as_ref()).collect();
    run.permissions = permissions.into_iter().cloned().collect();
    let wanted = |one: &Route| options.route.as_ref().is_none_or(|name| *name == one.label() || *name == one.name);
    let routes: Vec<&Route> = ready.routes.iter().filter(|one| wanted(one)).collect();
    if routes.is_empty() {
        return Err(match &options.route {
            Some(name) => format!("no route is named {name}. Write 'GET /path' or Unit.method"),
            None => "the app has no route".to_owned(),
        });
    }
    let mut report = Report::default();
    report.left_out.extend(ready.sessions.iter().map(|name| format!("{name}: a session (WebSocket)")));
    report.left_out.push("paths that modules serve themselves, such as webhooks, MCP or GraphQL".to_owned());
    let until = Instant::now() + options.time;
    // The findings, with the route of each, to repeat them after the run.
    let mut found: Vec<(Finding, &Route, bool)> = Vec::new();
    let (mut limited, mut unreachable, mut unmade) = (0_usize, 0_usize, 0_usize);
    let mut ended = false;
    for route in routes {
        let label = route.label();
        if route.stream {
            report.left_out.push(format!("{label} ({}): a stream", route.name));
            continue;
        }
        if ended {
            report.left_out.push(format!("{label} ({}): the run had stopped", route.name));
            continue;
        }
        if Instant::now() >= until {
            report.left_out.push(format!("{label} ({}): the time was up", route.name));
            continue;
        }
        let schema = |text: &String| serde_json::from_str::<Value>(text).ok();
        let Some(input) = schema(&route.input) else {
            report.left_out.push(format!("{label} ({}): its input has no schema", route.name));
            continue;
        };
        let output = route.output.as_ref().and_then(schema);
        let plan = Plan::new(input, options.seed, &label);
        let cases = match options.case {
            Some(one) => one..one.saturating_add(1),
            None => 0..options.cases,
        };
        // Once without a caller, with the input of case 0.
        let probe = (!route.public && cases.start == 0).then_some((0, false));
        let mut words = BTreeSet::new();
        let (mut reached, mut calls) = (false, 0);
        for (number, caller) in probe.into_iter().chain(cases.map(|number| (number, true))) {
            if Instant::now() >= until {
                report.notes.push(format!("the time was up during {label}, at case {number}"));
                break;
            }
            let Some((with, input)) = plan.case(number) else {
                unmade += 1;
                continue;
            };
            let outcome = match run.call(route, &input, caller) {
                Ok(outcome) => outcome,
                // What was found before is still reported.
                Err(why) => {
                    report.notes.push(format!("the run stopped at {label}, case {number}: {why}"));
                    ended = true;
                    break;
                }
            };
            calls += 1;
            match &outcome {
                Outcome::Answer(200..300, _) if caller => reached = true,
                Outcome::Answer(429, _) => limited += 1,
                Outcome::Answer(502..=504, _) => unreachable += 1,
                Outcome::NotRun(why) => {
                    report.notes.push(format!("{label}, case {number} did not run: {why}"));
                    break;
                }
                _ => {}
            }
            let Some(kind) = judged(&outcome, caller, output.as_ref()) else { continue };
            // A route that hangs or crashes costs a new start each time.
            let stop = matches!(kind, Kind::NoAnswer | Kind::Crash);
            if words.insert(kind.word()) {
                let with = if caller { with } else { format!("{with}, without a caller") };
                let finding = Finding {
                    route: label.clone(),
                    handler: route.name.clone(),
                    kind,
                    case: number,
                    with,
                    repeat: Repeat::Unchecked,
                };
                found.push((finding, route, caller));
            }
            if stop {
                break;
            }
        }
        report.calls += calls;
        report.tried += usize::from(calls > 0);
        // A route that was not called is named, never passed over.
        if calls == 0 {
            report.left_out.push(format!("{label} ({}): no case was run", route.name));
        }
        if calls > 0 && !reached && words.is_empty() {
            report.not_reached.push(format!("{label} ({})", route.name));
        }
    }
    // Each finding is tried alone, for as long again as the run may take.
    let until = Instant::now() + options.time;
    for (finding, route, caller) in &mut found {
        if options.case.is_some() {
            finding.repeat = Repeat::Alone;
            continue;
        }
        if ended || Instant::now() >= until {
            break;
        }
        match repeats(&mut run, options, finding, route, *caller) {
            Ok(alone) => finding.repeat = if alone { Repeat::Alone } else { Repeat::Run },
            Err(why) => {
                report.notes.push(format!("findings could not be tried alone: {why}"));
                ended = true;
            }
        }
    }
    report.findings = found.into_iter().map(|(finding, _, _)| finding).collect();
    for (count, text) in [
        (limited, "calls were refused by a rate limit (429), so they tested nothing"),
        (unreachable, "answers were 502, 503 or 504; the network is closed in a fuzz run, which may be the cause"),
        (unmade, "cases could not be made within 1 MiB"),
    ] {
        if count > 0 {
            report.notes.push(format!("{count} {text}"));
        }
    }
    Ok(report)
}

/// Whether the case of a finding shows it again on a new database.
fn repeats(
    run: &mut Run<'_>,
    options: &Options,
    finding: &Finding,
    route: &Route,
    caller: bool,
) -> Result<bool, String> {
    let schema = |text: &String| serde_json::from_str::<Value>(text).ok();
    let output = route.output.as_ref().and_then(schema);
    let plan = Plan::new(schema(&route.input).unwrap_or_default(), options.seed, &finding.route);
    let Some((_, input)) = plan.case(finding.case) else { return Ok(false) };
    run.open(false)?;
    let outcome = run.call(route, &input, caller)?;
    let again = judged(&outcome, caller, output.as_ref()).is_some_and(|kind| kind.word() == finding.kind.word());
    Ok(again)
}
