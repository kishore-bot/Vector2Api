//! The loop of `vector2 dev`: start a version, let it load, swap it in, and
//! start again when a file changes. The old version serves until the new one
//! has loaded and its start hooks have run, so neither a mistake in the code nor a
//! database that is down stops the server.
//!
//! The first version is a fresh process. A later one is a fork of a template
//! when that is as good as a fresh start, and a fresh process else.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::SystemTime;

use tokio::sync::mpsc::Receiver;
use v2_server::Signals;

use crate::choose;
use crate::dev::{self, Plan};
use crate::report::Record;
use crate::templates::Templates;
use crate::texts;
use crate::version::Version;
use crate::watch::{Batch, forget_bytecode};

/// Why the loop stops waiting, or stops.
pub enum Break {
    Change(Batch),
    Stop,
    Fail(String),
}

/// Where the loop hears about file changes and Ctrl+C.
pub struct Events {
    changes: Receiver<Batch>,
    signals: Signals,
}

impl Events {
    pub fn new(changes: Receiver<Batch>, signals: Signals) -> Self {
        Self { changes, signals }
    }

    /// Runs `work` until it ends. A change or a stop request ends the wait first.
    async fn until<T>(&mut self, work: impl Future<Output = T>) -> Result<T, Break> {
        tokio::select! {
            value = work => Ok(value),
            broke = self.interrupted() => Err(broke),
        }
    }

    async fn interrupted(&mut self) -> Break {
        tokio::select! {
            batch = self.changes.recv() => match batch {
                Some(batch) => Break::Change(batch),
                None => Break::Fail("the file watcher stopped".into()),
            },
            _ = self.signals.next() => Break::Stop,
        }
    }
}

/// What the loop keeps between two rounds.
#[derive(Default)]
struct State {
    current: Option<Version>,
    port: Option<u16>,
    /// The address that was last shown with `ready`.
    url: String,
    /// The time of day when the current version began to serve.
    since: String,
    /// The changes that no serving version has seen yet.
    pending: Option<Batch>,
    /// What the last version that served had loaded.
    record: Record,
    hot: Vec<String>,
    /// Whether the current version has said that it serves.
    ready: bool,
    /// Forks that did not load, one after the other.
    failed: u8,
    /// Of a service of a split app: the files that it reaches.
    reach: HashSet<String>,
    templates: Templates,
}

/// Runs until Ctrl+C (`Ok`), or until something cannot go on (`Err`).
pub async fn supervise(plan: &Arc<Plan>, events: &mut Events) -> Result<(), String> {
    let mut state = State {
        port: plan.port,
        ..State::default()
    };
    let outcome = loop {
        let broke = match round(plan, events, &mut state).await {
            Ok(()) => {
                println!("Nothing is running. Waiting for a change");
                events.interrupted().await
            }
            Err(broke) => broke,
        };
        match broke {
            Break::Change(batch) => {
                for change in &batch.changes {
                    println!("change {}", change.name);
                }
                state.templates.changed(&batch.changes);
                choose::merge(&mut state.pending, batch);
            }
            Break::Stop => break Ok(()),
            Break::Fail(message) => break Err(message),
        }
    };
    if let Some(mut version) = state.current.take() {
        version.stop().await;
    }
    outcome
}

/// How a new version was made.
enum Made {
    First,
    Fork { held: usize },
    Fresh(String),
}

/// After this many forks that did not load, a fresh process is tried: what
/// failed may come from the fork and not from the code.
const FORKS: u8 = 2;

/// A fork for the changes that wait, or how the fresh process that has to be
/// started is called.
async fn forked(plan: &Plan, state: &mut State) -> Result<(Version, Made), Made> {
    let Some(batch) = &state.pending else {
        return Err(Made::First);
    };
    // A version that was given up may have written the bytecode of the old file.
    forget_bytecode(&plan.folder, &batch.changes);
    let why = if plan.debug.is_some() {
        "--debug".into()
    } else if plan.full {
        "--full".into()
    } else if state.failed >= FORKS {
        state.failed = 0;
        "the last forks did not load".into()
    } else {
        match state.templates.version(&batch.changes).await {
            Ok(given) => return Ok((given.version, Made::Fork { held: given.held })),
            Err(why) => why,
        }
    };
    let why = choose::settings_change(&batch.changes).map_or(why.clone(), |file| {
        if plan.full || plan.debug.is_some() { file } else { format!("{file}; {why}") }
    });
    Err(Made::Fresh(why))
}

/// A service whose features have nothing to do with the changes goes on.
fn left_alone(plan: &Plan, state: &mut State) -> bool {
    let (Some(service), Some(batch)) = (&plan.service, &state.pending) else {
        return false;
    };
    let running = state.ready && state.current.as_mut().is_some_and(Version::is_running);
    if !running || !choose::can_leave(&batch.changes, &plan.features, &state.reach) {
        return false;
    }
    println!("service {service}: not started again, the change does not reach it");
    state.pending = None;
    true
}

/// One start: Ok when nothing runs any more, Err when a change or a stop came first.
async fn round(plan: &Arc<Plan>, events: &mut Events, state: &mut State) -> Result<(), Break> {
    if !left_alone(plan, state) {
        swap(plan, events, state).await?;
    }
    let State {
        current,
        templates,
        record,
        hot,
        pending,
        ..
    } = state;
    // After a version that did not load, its files are not known to import.
    let hot: &[String] = if pending.is_some() { &[] } else { hot };
    if let Some(current) = current {
        let waiting = async {
            tokio::select! {
                () = current.exited() => {}
                () = templates.advance(plan, record, hot) => {}
            }
        };
        events.until(waiting).await?;
    }
    Ok(())
}

/// Starts a new version, and lets it take over when it has loaded.
async fn swap(plan: &Arc<Plan>, events: &mut Events, state: &mut State) -> Result<(), Break> {
    let began = std::time::Instant::now();
    // `--debug-wait`: the new version opens the port before it loads the app.
    if plan.debug.is_some_and(|debug| debug.wait)
        && let Some(mut previous) = state.current.take()
    {
        previous.stop().await;
        state.ready = false;
    }
    // Asking a template for a fork is short and is not given up half way. A
    // fresh start may take long, so a change or a stop ends its wait.
    let (mut new, made) = match forked(plan, state).await {
        Ok(forked) => forked,
        Err(made) => {
            let new = events.until(Version::start(plan)).await?;
            (new.map_err(Break::Fail)?, made)
        }
    };
    let mut record = Record::default();
    let began_hooks = std::cell::Cell::new(false);
    let started = async {
        let how = new.says("loaded").await?;
        if how == "alone" {
            return Some(());
        }
        began_hooks.set(true);
        new.started(&mut record).await
    };
    let started = events.until(started).await;
    if !matches!(started, Ok(Some(()))) {
        new.stop().await;
        started?;
        if matches!(made, Made::Fork { .. }) {
            state.failed = state.failed.saturating_add(1);
        }
        if let Some(previous) = state.current.as_mut()
            && previous.is_running()
        {
            println!("{}", texts::still_serves(&state.since, began_hooks.get()));
        }
        return Ok(());
    }
    if let Some(mut previous) = state.current.take() {
        previous.stop().await;
    }
    state.ready = false;
    new.tell(&go_line(state.port)).await;
    let current = state.current.insert(new);
    let Some((url, since)) = events.until(current.ready(&mut record)).await? else {
        return Ok(());
    };
    if state.port == Some(0) {
        state.port = port_of(&url).or(state.port);
    }
    let tcp_off = dev::http_tcp_off(&plan.folder);
    let line = match (&state.pending, made) {
        (Some(batch), Made::Fork { held }) => {
            let took = choose::took(batch, SystemTime::now());
            Some(match choose::settings_change(&batch.changes) {
                Some(why) => choose::restarted(&why, took),
                None => {
                    let files = record.files.len().saturating_sub(held);
                    choose::reloaded(&batch.changes, files, took)
                }
            })
        }
        (Some(batch), Made::Fresh(why)) => {
            Some(choose::restarted(&why, choose::took(batch, SystemTime::now())))
        }
        _ => None,
    };
    // The address is shown at the first start that serves, and when it changes.
    let new_address = line.is_none() || state.url != url;
    if let Some(line) = line {
        println!("{line}");
    }
    if new_address {
        let seconds = began.elapsed().as_secs_f64();
        println!("{}", texts::ready_line(&url, seconds, tcp_off));
        state.url = url;
    }
    state.since = since;
    state.ready = true;
    state.failed = 0;
    if let Some(batch) = state.pending.take() {
        state.hot = choose::hot(&batch.changes, &record);
    }
    state.record = record;
    if plan.service.is_some() {
        // Until it is read, every change starts the service again.
        state.reach.clear();
        if let Some(current) = state.current.as_mut() {
            state.reach = events.until(current.reach()).await?;
        }
    }
    Ok(())
}

fn go_line(port: Option<u16>) -> String {
    match port {
        Some(port) => format!("go {port}"),
        None => "go".into(),
    }
}

/// The port at the end of `https://host:port`.
fn port_of(url: &str) -> Option<u16> {
    url.rsplit(':').next()?.trim_end_matches('/').parse().ok()
}

#[cfg(test)]
mod tests {
    use super::{go_line, port_of};

    #[test]
    fn port_is_read_from_the_url() {
        assert_eq!(port_of("https://localhost:8443"), Some(8443));
        assert_eq!(port_of("https://[::1]:9000/"), Some(9000));
        assert_eq!(port_of("https://localhost"), None);
        assert_eq!(go_line(None), "go");
        assert_eq!(go_line(Some(80)), "go 80");
    }
}
