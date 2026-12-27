//! `/readyz`: whether the databases of the app answer.
//!
//! Each database of `[db]` is asked for `db.alive/1`: one trip on a pooled
//! connection. A database that does not answer within `[pulse] ready_timeout` is
//! asked a second time; only two misses in a row make the app not ready. One miss,
//! or a late answer, is "slow" and the app stays ready. A load balancer asks often
//! and anybody may ask, so only one look runs at a time, beside the requests: a
//! caller who leaves does not end it. Its result is kept for a few seconds.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;
use v2_sdk::{Ask, AsyncHost, Call, Host, Level, Reply, Val};

use crate::State;

/// Between the two tries: a refused connection answers at once.
const PAUSE: Duration = Duration::from_millis(200);
const KEPT: Duration = Duration::from_secs(5);
/// How long a caller waits for a look. Load balancers often give up after 1 s.
const WAIT: Duration = Duration::from_millis(800);

/// What a look found: the entries that did not answer, and the slow ones.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) down: Vec<String>,
    pub(crate) slow: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Readiness {
    last: Option<(Instant, Found)>,
    looking: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Known {
    /// The result that is kept.
    Fresh(Found),
    /// Nothing fresh: the caller looks now.
    Look,
    /// Another caller looks. The result before, when there is one.
    Busy(Option<Found>),
}

impl Readiness {
    pub(crate) fn ask(&mut self, now: Instant) -> Known {
        match &self.last {
            Some((at, found)) if now.saturating_duration_since(*at) < KEPT => Known::Fresh(found.clone()),
            last if self.looking => Known::Busy(last.as_ref().map(|(_, found)| found.clone())),
            _ => {
                self.looking = true;
                Known::Look
            }
        }
    }

    /// The result of the last look, however old.
    pub(crate) fn before(&self) -> Option<Found> {
        self.last.as_ref().map(|(_, found)| found.clone())
    }

    /// Keeps a result. Says whether it differs from the one before.
    pub(crate) fn keep(&mut self, now: Instant, found: Found) -> bool {
        let fine = Found::default();
        let changed = *self.last.as_ref().map_or(&fine, |(_, before)| before) != found;
        self.last = Some((now, found));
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
    /// How long one database may take to answer.
    limit: Duration,
}

/// What the databases answer. `None`: not known yet, or the app does not serve yet.
pub(crate) async fn look(call: &Call<State>) -> Option<Found> {
    let state = call.instance();
    // The guard of the lock ends before anything waits.
    let known = locked(&state.readiness).ask(Instant::now());
    match known {
        Known::Fresh(found) => return Some(found),
        Known::Busy(before) => return before,
        Known::Look => {}
    }
    let looking = Looking(Arc::clone(&state.readiness));
    let look = Look {
        host: state.host,
        modules: call.host().clone(),
        engine: state.engine,
        limit: state.config.ready_timeout,
    };
    let (done, wait) = oneshot::channel();
    let started = call.background(async move {
        let found = look.run().await;
        if let Some(found) = &found {
            look.keep(&looking.0, found.clone());
        }
        drop(looking);
        // Nobody may wait any more.
        let _ = done.send(found);
    });
    if let Err(error) = started {
        state.host.log(Level::Warn, &format!("pulse: /readyz cannot look: {}", error.message()));
    }
    match tokio::time::timeout(WAIT, wait).await {
        Ok(Ok(found)) => found,
        // Too slow for this caller: what the last look found.
        _ => locked(&state.readiness).before(),
    }
}

/// How one database did in a look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Up,
    Slow,
    Down,
}

/// The verdict after the tries: `took` of the one that answered, and whether an
/// earlier one missed. Late is more than half of the limit.
pub(crate) fn verdict(took: Option<Duration>, missed: bool, limit: Duration) -> Answer {
    match took {
        None => Answer::Down,
        Some(took) if missed || took > limit / 2 => Answer::Slow,
        Some(_) => Answer::Up,
    }
}

fn names(entries: &[String]) -> String {
    entries.iter().map(|entry| name(entry)).collect::<Vec<_>>().join("], [")
}

impl Look {
    fn keep(&self, readiness: &Mutex<Readiness>, found: Found) {
        let changed = locked(readiness).keep(Instant::now(), found.clone());
        if !changed {
            return;
        }
        if !found.down.is_empty() {
            let message = format!("pulse: /readyz: not ready, no answer from [{}]", names(&found.down));
            self.host.log(Level::Warn, &message);
        } else if !found.slow.is_empty() {
            let message = format!("pulse: /readyz: ready, but [{}] answers slowly", names(&found.slow));
            self.host.log(Level::Warn, &message);
        } else {
            self.host.log(Level::Info, "pulse: /readyz: every database answers again");
        }
    }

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

    /// Two tries at most; the second only after a miss.
    async fn answer(&self, database: v2_sdk::Remote, entry: &str) -> Answer {
        for attempt in 0..2 {
            if attempt > 0 {
                tokio::time::sleep(PAUSE).await;
            }
            let began = Instant::now();
            let args = Val::list([Val::from(entry.to_owned())]);
            if let Ok(Ok(_)) = tokio::time::timeout(self.limit, self.modules.ask(database, args)).await {
                return verdict(Some(began.elapsed()), attempt > 0, self.limit);
            }
        }
        verdict(None, true, self.limit)
    }

    async fn run(&self) -> Option<Found> {
        let mut entries = self.entries().await?;
        // A `[db]` without a kind is not named: ask for it, and an app without a
        // database has no such service.
        let unnamed = entries.is_empty();
        if unnamed {
            entries.push(String::new());
        }
        let mut found = Found::default();
        for entry in entries {
            // Found now and not in `open`: the database may open after this module.
            let Some(database) = self.host.find("db.alive/1", &entry) else {
                if !unnamed {
                    found.down.push(entry);
                }
                continue;
            };
            match self.answer(database, &entry).await {
                Answer::Up => {}
                Answer::Slow => found.slow.push(entry),
                Answer::Down => found.down.push(entry),
            }
        }
        Some(found)
    }
}
