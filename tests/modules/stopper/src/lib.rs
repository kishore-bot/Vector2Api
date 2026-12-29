//! Fixture `stopper`: what a stop of the app does to the work of a module. It
//! writes a line to the file `[stopper] log` for each step. `[stopper] mode`:
//!
//! - `waits` (default): background work that asked for the stop. Its run of the
//!   app is cancelled by the stop; then it reaches `work.seen/1` and
//!   `engine.call/1`, and stores.
//! - `never`: work that never asks, so the close drops it.
//! - `hangs`: work that asked and never ends.
//! - `fail-start`: work that asked, and a `prepare` that fails.
//!
//! `stopper.about/1` gives what `engine.about/1` answers.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use v2_sdk::{
    Args, AsyncHost, Call, Error, Host, Module, Remote, Reply, Service, Settings, Val, Work, settings,
};

pub struct Stopper;

pub struct Config {
    mode: String,
    log: Option<PathBuf>,
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let mut config = Self { mode: "waits".to_owned(), log: None };
        for (key, value) in settings::pairs("stopper", args)? {
            match key.as_str() {
                "folder" | "flavor" => {}
                "mode" => config.mode = settings::text("stopper", "mode", value)?,
                "log" => config.log = Some(settings::text("stopper", "log", value)?.into()),
                other => return Err(settings::unknown("stopper", other, &["mode", "log"])),
            }
        }
        Ok(config)
    }
}

/// The log of the steps. `closed` is written when the instance is freed.
struct Notes(Option<PathBuf>);

impl Notes {
    fn add(&self, line: &str) {
        let Some(path) = &self.0 else { return };
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            // A test reads the file; a line that is lost makes it fail.
            let _ = writeln!(file, "{line}");
        }
    }
}

pub struct State {
    mode: String,
    notes: Arc<Notes>,
    about: Option<Remote>,
    works: Option<Remote>,
    work: Option<Remote>,
    door: Option<Remote>,
    seen: Option<Remote>,
}

impl Drop for State {
    fn drop(&mut self) {
        self.notes.add("closed");
    }
}

impl Module for Stopper {
    type Settings = Config;
    type Instance = State;

    const NAME: &'static str = "stopper";
    const RELEASE: &'static str = "1.0.0";
    const SERVICES: &'static [Service<State>] = &[
        Service::later("stopper.prepare/1", prepare),
        Service::later("stopper.ready/1", ready),
        Service::later("stopper.about/1", about),
    ];

    fn open(config: Config, host: &Host) -> Result<State, Error> {
        Ok(State {
            mode: config.mode,
            notes: Arc::new(Notes(config.log)),
            about: host.find("engine.about/1", ""),
            works: host.find("engine.works/1", ""),
            work: host.find("engine.work/1", ""),
            door: host.find("engine.call/1", ""),
            seen: host.find("work.seen/1", ""),
        })
    }

    fn start(state: Arc<State>, host: AsyncHost) -> Option<Work> {
        let mode = state.mode.clone();
        let notes = Arc::clone(&state.notes);
        match mode.as_str() {
            "never" => Some(Box::pin(async move {
                tokio::time::sleep(Duration::from_secs(30)).await;
                notes.add("never-finished");
                Ok(Reply::Nothing)
            })),
            "hangs" => Some(Box::pin(async move {
                host.stopping().await;
                notes.add("stopping");
                std::future::pending::<()>().await;
                Ok(Reply::Nothing)
            })),
            "fail-start" => Some(Box::pin(async move {
                host.stopping().await;
                tokio::time::sleep(Duration::from_millis(100)).await;
                notes.add("stored");
                Ok(Reply::Nothing)
            })),
            _ => None,
        }
    }
}

fn found(remote: Option<Remote>) -> Result<Remote, Error> {
    remote.ok_or_else(|| Error::failed("old_engine", "a service of the engine or of `work` is missing"))
}

fn prepare(call: Call<State>) -> Work {
    Box::pin(async move {
        match call.instance().mode.as_str() {
            "fail-start" => Err(Error::refused("not_ready", "stopper: the start fails on purpose")),
            _ => Ok(Reply::Nothing),
        }
    })
}

/// What the answer of an ask was, in a word.
fn said(result: &Result<Reply, Error>) -> String {
    match result {
        Ok(Reply::Value(Val::List(items))) => match items.first() {
            Some(Val::Int(status)) => status.to_string(),
            _ => "ok".to_owned(),
        },
        Ok(_) => "ok".to_owned(),
        Err(error) => error.code().to_owned(),
    }
}

/// The work that outlives the requests: started before the port is open.
async fn outlive(host: AsyncHost, notes: Arc<Notes>, work: Remote, number: i64, seen: Remote, door: Remote) {
    // Asked first, so the stop waits for this task.
    let stop = host.stopping();
    let run = Val::list([
        Val::from(number),
        Val::Null,
        Val::Null,
        Val::list([]),
        Val::from(b"{}".to_vec()),
        Val::from(600i64),
        Val::from("stop-run"),
        Val::Bool(false),
    ]);
    let ran = host.ask(work, run).await;
    notes.add(&format!("work {}", said(&ran)));
    let peer = host.ask(seen, Val::list([])).await;
    notes.add(&format!("peer {}", said(&peer)));
    let args = Val::list([Val::from(0i64), Val::Null, Val::from(b"{}".to_vec())]);
    let called = host.ask(door, args).await;
    notes.add(&format!("call {}", said(&called)));
    tokio::time::sleep(Duration::from_millis(100)).await;
    notes.add("stored");
    stop.await;
}

fn ready(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        if state.mode != "waits" {
            return Ok(Reply::Nothing);
        }
        let works = found(state.works)?;
        let listed = call.host().ask(works, Val::list([Val::from("stopper")])).await?;
        // The first marked method of the app, if there is one.
        let number = match listed {
            Reply::Value(Val::List(items)) => match items.first() {
                Some(Val::List(parts)) => match parts.first() {
                    Some(Val::Int(number)) => Some(*number),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        let Some(number) = number else {
            return Ok(Reply::Nothing);
        };
        let (work, seen, door) = (found(state.work)?, found(state.seen)?, found(state.door)?);
        let notes = Arc::clone(&state.notes);
        call.background(outlive(call.host().clone(), notes, work, number, seen, door))?;
        Ok(Reply::Nothing)
    })
}

fn about(call: Call<State>) -> Work {
    Box::pin(async move {
        let remote = found(call.instance().about)?;
        call.host().ask(remote, Val::list([])).await
    })
}

v2_sdk::export_module!(Stopper);
