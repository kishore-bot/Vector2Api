//! `/readyz`: whether the databases of the app answer.
//!
//! No agreement for a health service exists between modules, so each database
//! of `[db]` is asked for the word `status` of its `db.command/1`: it opens a
//! connection of its own, only reads, and every database module has it. A load
//! balancer asks often and anybody may ask, so only one look runs at a time,
//! beside the requests: a caller who leaves does not end it, and the database
//! module could not be stopped half way anyway. Its result is kept for a few
//! seconds.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;
use v2_sdk::{Ask, AsyncHost, Call, Host, Level, Reply, Val};

use crate::State;

/// What one database has to answer.
const LIMIT: Duration = Duration::from_secs(2);
const KEPT: Duration = Duration::from_secs(5);
/// How long a caller waits for a look. Load balancers often give up after 1 s.
const WAIT: Duration = Duration::from_millis(800);

/// The entries of the databases that did not answer.
type Down = Vec<String>;

#[derive(Default)]
pub(crate) struct Readiness {
    last: Option<(Instant, Down)>,
    looking: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Known {
    /// The result that is kept.
    Fresh(Down),
    /// Nothing fresh: the caller looks now.
    Look,
    /// Another caller looks. The result before, when there is one.
    Busy(Option<Down>),
}

impl Readiness {
    pub(crate) fn ask(&mut self, now: Instant) -> Known {
        match &self.last {
            Some((at, down)) if now.saturating_duration_since(*at) < KEPT => Known::Fresh(down.clone()),
            last if self.looking => Known::Busy(last.as_ref().map(|(_, down)| down.clone())),
            _ => {
                self.looking = true;
                Known::Look
            }
        }
    }

    /// The result of the last look, however old.
    pub(crate) fn before(&self) -> Option<Down> {
        self.last.as_ref().map(|(_, down)| down.clone())
    }

    /// Keeps a result. Says whether it differs from the one before.
    pub(crate) fn keep(&mut self, now: Instant, down: Down) -> bool {
        let changed = self.last.as_ref().map_or(!down.is_empty(), |(_, before)| *before != down);
        self.last = Some((now, down));
        self.looking = false;
        changed
    }
}

fn locked(readiness: &Mutex<Readiness>) -> MutexGuard<'_, Readiness> {
    readiness.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lets the next caller look when the look ends without a result. It belongs to
/// the look and not to the caller.
pub(crate) struct Looking(pub(crate) Arc<Mutex<Readiness>>);

impl Drop for Looking {
    fn drop(&mut self) {
        locked(&self.0).looking = false;
    }
}

pub(crate) fn name(entry: &str) -> String {
    if entry.is_empty() { "db".to_owned() } else { format!("db.{entry}") }
}

/// What a look needs; it lives on after the call that started it.
struct Look {
    host: Host,
    modules: AsyncHost,
    engine: Ask,
    folder: String,
}

/// The databases that do not answer. `None`: not known yet, or the app does not
/// serve yet.
pub(crate) async fn down(call: &Call<State>) -> Option<Down> {
    let state = call.instance();
    // The guard of the lock ends before anything waits.
    let known = locked(&state.readiness).ask(Instant::now());
    match known {
        Known::Fresh(down) => return Some(down),
        Known::Busy(before) => return before,
        Known::Look => {}
    }
    let looking = Looking(Arc::clone(&state.readiness));
    let look = Look {
        host: state.host,
        modules: call.host().clone(),
        engine: state.engine,
        folder: state.config.folder.to_string_lossy().into_owned(),
    };
    let (found, wait) = oneshot::channel();
    let started = call.background(async move {
        let down = look.run().await;
        if let Some(down) = &down {
            look.keep(&looking.0, down.clone());
        }
        drop(looking);
        // Nobody may wait any more.
        let _ = found.send(down);
    });
    if let Err(error) = started {
        state.host.log(Level::Warn, &format!("pulse: /readyz cannot look: {}", error.message()));
    }
    match tokio::time::timeout(WAIT, wait).await {
        Ok(Ok(down)) => down,
        // Too slow for this caller: what the last look found.
        _ => locked(&state.readiness).before(),
    }
}

impl Look {
    fn keep(&self, readiness: &Mutex<Readiness>, down: Down) {
        let changed = locked(readiness).keep(Instant::now(), down.clone());
        if changed && down.is_empty() {
            self.host.log(Level::Info, "pulse: /readyz: every database answers again");
        } else if changed {
            let names: Vec<String> = down.iter().map(|entry| name(entry)).collect();
            let message = format!("pulse: /readyz: not ready, no answer from [{}]", names.join("], ["));
            self.host.log(Level::Warn, &message);
        }
    }
}

impl Look {
    /// The entries that the engine names, or `None` before the server runs.
    async fn entries(&self) -> Option<Vec<String>> {
        let asked = Val::list([Val::from(0_i64), Val::from(0_i64), Val::Bool(true)]);
        match self.engine.ask(asked).await {
            Ok(Reply::Value(Val::List(entries))) => Some(
                entries
                    .into_iter()
                    .filter_map(|entry| match entry {
                        Val::Text(entry) => Some(entry),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => None,
        }
    }

    async fn run(&self) -> Option<Down> {
        let mut entries = self.entries().await?;
        // A `[db]` without a kind is not named: ask for it, and an app without a
        // database has no such service.
        let unnamed = entries.is_empty();
        if unnamed {
            entries.push(String::new());
        }
        let mut down = Vec::new();
        for entry in entries {
            // Found now and not in `open`: the database may open after this module.
            let Some(database) = self.host.find("db.command/1", &entry) else {
                if !unnamed {
                    down.push(entry);
                }
                continue;
            };
            let args = Val::list([
                Val::from(entry.clone()),
                Val::from(self.folder.clone()),
                Val::list([Val::from("status".to_owned())]),
                Val::from("release".to_owned()),
            ]);
            let answered = match tokio::time::timeout(LIMIT, self.modules.ask(database, args)).await {
                Ok(Ok(_)) => true,
                // Every module gives a failed connection another code. This one
                // is for words, settings and files: the database is not the fault.
                Ok(Err(error)) => error.code() == "E_VALIDATION",
                Err(_) => false,
            };
            if !answered {
                down.push(entry);
            }
        }
        Some(down)
    }
}
