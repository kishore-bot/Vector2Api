//! The book of one worker, for an app without a database. Its runs are short and
//! none waits for a yes; `ready` sees to that. The spend counts for this worker.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use v2_sdk::Error;

use super::{Allowance, Book, Claim};
use crate::errors::conflict;
use crate::memo::{Run, State};
use crate::memory::held::Held;

/// The most runs and spend rows kept at once.
const MOST: usize = 65_536;

struct Row {
    run: Run,
    token: String,
    lease: Instant,
    until: Instant,
    changed: Instant,
}

#[derive(Default)]
struct Pages {
    runs: HashMap<(String, String), Row>,
    spend: HashMap<(String, i64, String), (i64, i64)>,
    next: u64,
}

#[derive(Default)]
pub(crate) struct MemBook {
    pages: Mutex<Pages>,
    /// Tests move the clock instead of waiting.
    ahead: Mutex<Duration>,
    pub(crate) held: Held,
}

fn after(seconds: i64) -> Duration {
    Duration::from_secs(u64::try_from(seconds).unwrap_or(0))
}

impl MemBook {
    fn pages(&self) -> MutexGuard<'_, Pages> {
        self.pages.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> Instant {
        Instant::now() + *self.ahead.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn pass(&self, seconds: u64) {
        *self.ahead.lock().unwrap_or_else(PoisonError::into_inner) += Duration::from_secs(seconds);
    }
}

fn key(tenant: &str, id: &str) -> (String, String) {
    (tenant.to_owned(), id.to_owned())
}

impl Book for MemBook {
    async fn create(&self, tenant: &str, run: &Run, token: &str, lease: i64) -> Result<String, Error> {
        let now = self.now();
        let mut pages = self.pages();
        if pages.runs.len() >= MOST {
            return Err(conflict("Too many agent runs at once. Try again later."));
        }
        pages.next += 1;
        let id = format!("m{}", pages.next);
        let mut run = run.clone();
        run.id.clone_from(&id);
        let row = Row { run, token: token.to_owned(), lease: now + after(lease), until: now, changed: now };
        pages.runs.insert(key(tenant, &id), row);
        Ok(id)
    }

    async fn get(&self, tenant: &str, id: &str) -> Result<Option<Run>, Error> {
        Ok(self.pages().runs.get(&key(tenant, id)).map(|row| row.run.clone()))
    }

    async fn save(&self, tenant: &str, run: &Run, token: &str, lease: i64) -> Result<bool, Error> {
        let now = self.now();
        let mut pages = self.pages();
        let Some(row) = pages.runs.get_mut(&key(tenant, &run.id)) else { return Ok(false) };
        if row.token != token || row.run.state != State::Running {
            return Ok(false);
        }
        row.run = run.clone();
        row.changed = now;
        row.lease = now + after(lease);
        // For a waiting run `lease` is the time the question stays open.
        row.until = now + after(lease);
        Ok(true)
    }

    async fn claim(&self, tenant: &str, run: &Run, claim: Claim, token: &str, lease: i64) -> Result<bool, Error> {
        let now = self.now();
        let mut pages = self.pages();
        let Some(row) = pages.runs.get_mut(&key(tenant, &run.id)) else { return Ok(false) };
        let good = match claim {
            Claim::Yes => row.run.state == State::Approved && row.until > now && row.run.digest == run.digest,
            Claim::No => row.run.state == State::Declined,
            Claim::Late => matches!(row.run.state, State::Approved | State::Waiting) && row.until <= now,
            Claim::Dead => row.run.state == State::Running && row.lease <= now,
        };
        if good {
            row.run.state = State::Running;
            row.changed = now;
            row.run.digest.clear();
            token.clone_into(&mut row.token);
            row.lease = now + after(lease);
        }
        Ok(good)
    }

    async fn decide(&self, tenant: &str, id: &str, digest: &str, yes: bool, seconds: i64) -> Result<bool, Error> {
        let now = self.now();
        let mut pages = self.pages();
        let Some(row) = pages.runs.get_mut(&key(tenant, id)) else { return Ok(false) };
        if row.run.state != State::Waiting || row.run.digest != digest || row.until <= now {
            return Ok(false);
        }
        row.run.state = if yes { State::Approved } else { State::Declined };
        row.until = now + after(seconds);
        row.changed = now;
        Ok(true)
    }

    async fn stop(&self, tenant: &str, id: &str, user: &str) -> Result<bool, Error> {
        let now = self.now();
        let mut pages = self.pages();
        let Some(row) = pages.runs.get_mut(&key(tenant, id)) else { return Ok(false) };
        let ended = matches!(row.run.state, State::Done | State::Stopped | State::Failed);
        if row.run.user != user || ended {
            return Ok(false);
        }
        row.run.state = State::Stopped;
        row.changed = now;
        row.run.digest.clear();
        Ok(true)
    }

    async fn waiting(&self, tenant: &str, user: Option<&str>) -> Result<Vec<Run>, Error> {
        let now = self.now();
        let pages = self.pages();
        let rows = pages.runs.iter().filter(|((of, _), row)| {
            of == tenant
                && row.run.state == State::Waiting
                && row.until > now
                && user.is_none_or(|user| user == row.run.user)
        });
        Ok(rows.take(50).map(|(_, row)| row.run.clone()).collect())
    }

    async fn unfinished(&self, tenant: &str, user: &str) -> Result<Vec<Run>, Error> {
        let pages = self.pages();
        let rows = pages.runs.iter().filter(|((of, _), row)| {
            let ended = matches!(row.run.state, State::Done | State::Stopped | State::Failed);
            of == tenant && row.run.user == user && !ended
        });
        Ok(rows.take(50).map(|(_, row)| row.run.clone()).collect())
    }

    async fn remove(&self, tenant: &str, id: &str, user: &str) -> Result<bool, Error> {
        let mut pages = self.pages();
        let ended = pages.runs.get(&key(tenant, id)).is_some_and(|row| {
            row.run.user == user && matches!(row.run.state, State::Done | State::Stopped | State::Failed)
        });
        if ended {
            pages.runs.remove(&key(tenant, id));
        }
        Ok(ended)
    }

    async fn clean(&self, keep: i64, before_day: i64, most: i64) -> Result<i64, Error> {
        let now = self.now();
        let mut pages = self.pages();
        let most = usize::try_from(most).unwrap_or(0);
        let old: Vec<_> = pages
            .runs
            .iter()
            .filter(|(_, row)| row.changed + after(keep) <= now && row.lease <= now)
            .map(|(at, _)| at.clone())
            .take(most)
            .collect();
        for at in &old {
            pages.runs.remove(at);
        }
        pages.spend.retain(|(_, day, _), _| *day >= before_day);
        Ok(i64::try_from(old.len()).unwrap_or(0))
    }

    async fn reserve(&self, tenant: &str, day: i64, allow: &Allowance<'_>, tokens: i64) -> Result<bool, Error> {
        let mut pages = self.pages();
        if pages.spend.len() >= MOST {
            pages.spend.retain(|(_, of, _), _| *of == day);
        }
        let place = (tenant.to_owned(), day, allow.who.to_owned());
        if pages.spend.len() >= MOST && !pages.spend.contains_key(&place) {
            return Ok(false);
        }
        let (used, calls) = pages.spend.entry(place).or_default();
        if used.saturating_add(tokens) > allow.tokens || *calls >= allow.calls {
            return Ok(false);
        }
        *used += tokens;
        *calls += 1;
        Ok(true)
    }

    async fn settle(&self, tenant: &str, day: i64, who: &str, change: i64) -> Result<(), Error> {
        if let Some((used, _)) = self.pages().spend.get_mut(&(tenant.to_owned(), day, who.to_owned())) {
            *used = used.saturating_add(change).max(0);
        }
        Ok(())
    }

    async fn release(&self, tenant: &str, day: i64, who: &str, tokens: i64) -> Result<(), Error> {
        if let Some((used, calls)) = self.pages().spend.get_mut(&(tenant.to_owned(), day, who.to_owned())) {
            *used = used.saturating_sub(tokens).max(0);
            *calls = (*calls - 1).max(0);
        }
        Ok(())
    }

    fn forget(&self, tenant: &str, id: &str) {
        self.pages().runs.remove(&key(tenant, id));
    }
}
