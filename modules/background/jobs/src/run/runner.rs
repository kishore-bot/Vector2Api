//! Takes jobs for the free places of this process and runs them.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};

use crate::ids;
use crate::registry::Registry;
use crate::run::judge::Rules;
use crate::run::one::one;
use crate::run::port::{Claim, Port};

/// The pause right after there was something to do. A job that was added in a
/// transaction is seen only when that one commits.
const SHORTEST: Duration = Duration::from_millis(50);
const MOST_LOOKED: i64 = 200;
/// The longest pause after the engine took no work.
const MOST_HELD: Duration = Duration::from_secs(30);

pub(crate) struct Runner<P: Port> {
    pub(crate) port: P,
    pub(crate) jobs: Arc<Registry>,
    pub(crate) rules: Rules,
    pub(crate) places: Arc<AtomicUsize>,
}

impl<P: Port> Runner<P> {
    /// Takes as many jobs as there are free places. Gives how many it started.
    ///
    /// The place of a name is a row of the database, so `concurrency` counts over
    /// all workers. A name whose places are all taken is left out of the next look.
    pub(crate) async fn fill(&self, running: &mut JoinSet<bool>) -> usize {
        let mut full: HashSet<String> = HashSet::new();
        let mut started = 0;
        let places = self.places.load(Ordering::Relaxed);
        // Looks again while a full name, or a job that another worker took, hid
        // others. Each full name is left out from then on, so this ends.
        let mut again = 3;
        loop {
            let mut gone = false;
            let free = places.saturating_sub(running.len());
            let names: Vec<String> = self
                .jobs
                .names()
                .filter(|name| self.jobs.get(name).is_some_and(|job| !full.contains(&job.name)))
                .cloned()
                .collect();
            if free == 0 || names.is_empty() {
                break;
            }
            let many = i64::try_from(free.saturating_mul(2)).unwrap_or(MOST_LOOKED).min(MOST_LOOKED);
            let found = match self.port.look(names, many).await {
                Ok(found) => found,
                Err(error) => {
                    let message = format!("jobs: the queue could not be read ({})", error.code());
                    self.port.warn_rarely("read", &message);
                    break;
                }
            };
            let before = full.len();
            for (id, name) in found {
                if running.len() >= places {
                    break;
                }
                let Some(job) = self.jobs.get(&name) else { continue };
                if full.contains(&job.name) {
                    continue;
                }
                let Ok(token) = ids::token() else { break };
                let asked = Instant::now();
                match self.port.claim(&id, &job.name, job.concurrency, &token, self.rules.lease).await {
                    Ok(Claim::Job(claimed)) => {
                        running.spawn_local(one(self.port.clone(), job.clone(), *claimed, token, self.rules, asked));
                        started += 1;
                    }
                    Ok(Claim::Full) => {
                        full.insert(job.name.clone());
                    }
                    Ok(Claim::Gone) => gone = true,
                    Err(error) => {
                        let message = format!("jobs: job {id} could not be taken ({})", error.code());
                        self.port.warn_rarely("take", &message);
                    }
                }
            }
            if full.len() == before {
                again -= 1;
                if !gone || again == 0 {
                    break;
                }
            }
        }
        started
    }

    /// Runs until `stop` ends, and then until the running tries have stored their
    /// end. Dropping it drops every running try, which cancels it; its lease then
    /// ends and another worker runs it again.
    pub(crate) async fn run(&self, wake: &Notify, longest: Duration, stop: impl Future<Output = ()>) {
        tokio::pin!(stop);
        let mut stopped = false;
        let mut running = JoinSet::new();
        let mut wait = SHORTEST;
        let mut held = Held::default();
        loop {
            while let Some(ended) = running.try_join_next() {
                held.note(ended.unwrap_or(false));
            }
            if stopped && running.is_empty() {
                return;
            }
            let held_for = held.left();
            // Not inside the select: a take that is dropped half way leaves a row taken.
            if !stopped && held_for.is_none() && self.fill(&mut running).await > 0 {
                wait = SHORTEST;
            }
            tokio::select! {
                biased;
                () = &mut stop, if !stopped => stopped = true,
                () = sleep(held_for.unwrap_or(wait)), if !stopped => wait = (wait * 2).min(longest),
                () = wake.notified(), if !stopped => wait = SHORTEST,
                Some(ended) = running.join_next(), if !running.is_empty() => {
                    held.note(ended.unwrap_or(false));
                    wait = SHORTEST;
                }
            }
        }
    }
}

/// While the engine takes no work, no row is claimed only to be given back.
#[derive(Default)]
struct Held {
    until: Option<Instant>,
    /// How long the next hold lasts, after the first one.
    last: Duration,
}

impl Held {
    fn note(&mut self, full: bool) {
        if !full {
            self.last = Duration::ZERO;
        } else if self.left().is_none() {
            // Once for all the tries that the engine refused together.
            self.last = (self.last * 2).clamp(Duration::from_secs(1), MOST_HELD);
            self.until = Some(Instant::now() + self.last);
        }
    }

    fn left(&self) -> Option<Duration> {
        self.until.and_then(|until| until.checked_duration_since(Instant::now())).filter(|left| !left.is_zero())
    }
}

#[cfg(test)]
mod tests;
