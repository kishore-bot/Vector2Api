//! Quotas per tenant and per user, in memory for this worker. A call reserves its
//! worst case before it starts. The seat settles with the real usage; if it is
//! dropped first (cancelled, timed out), it charges the reservation as spent.
//! Each worker counts for itself; the durable ledger comes later.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use v2_sdk::Error;

use crate::cells::Asker;
use crate::error::{busy, quota, spend};
use crate::profile::Limits;

const WINDOW: Duration = Duration::from_secs(60);
/// The most groups kept at once. Idle ones are dropped first; if none is idle, a new one is refused.
const MAX_GROUPS: usize = 65_536;

/// Who a reservation counts against.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    Tenant(String),
    User(String, String),
    /// A job or a start hook with no caller: one group of its own.
    Job,
}

impl Key {
    /// The groups a caller counts against: its tenant and its user. A job counts once.
    pub(crate) fn of(asker: Option<&Asker>) -> Vec<Self> {
        match asker {
            Some(asker) => vec![Self::Tenant(asker.tenant.clone()), Self::User(asker.tenant.clone(), asker.user.clone())],
            None => vec![Self::Job],
        }
    }
}

#[derive(Default)]
struct Group {
    requests: VecDeque<Instant>,
    /// (time, reservation id, tokens). The tokens are replaced when the call settles.
    tokens: VecDeque<(Instant, u64, u64)>,
    token_sum: u64,
    running: u64,
    pending_cost: u64,
    day: u64,
    day_cost: u64,
    month: u64,
    month_cost: u64,
}

impl Group {
    fn expire(&mut self, now: Instant) {
        while self.requests.front().is_some_and(|at| now.duration_since(*at) >= WINDOW) {
            self.requests.pop_front();
        }
        while self.tokens.front().is_some_and(|(at, _, _)| now.duration_since(*at) >= WINDOW) {
            if let Some((_, _, tokens)) = self.tokens.pop_front() {
                self.token_sum = self.token_sum.saturating_sub(tokens);
            }
        }
    }

    /// Rolls the day and the month over, so each cost starts at zero in a new period.
    fn roll(&mut self, day: u64, month: u64) {
        if self.day != day {
            self.day = day;
            self.day_cost = 0;
        }
        if self.month != month {
            self.month = month;
            self.month_cost = 0;
        }
    }

    fn idle(&self) -> bool {
        self.running == 0 && self.pending_cost == 0 && self.requests.is_empty() && self.tokens.is_empty() && self.day_cost == 0 && self.month_cost == 0
    }
}

#[derive(Default)]
struct Books {
    groups: HashMap<Key, Group>,
    next_id: u64,
}

/// The quota book of one worker. Clone the `Arc` freely.
#[derive(Default)]
pub(crate) struct Ledger {
    books: Mutex<Books>,
}

impl Ledger {
    /// Reserves one call against every group. All groups pass or none is charged.
    pub(crate) fn admit(self: &Arc<Self>, keys: Vec<Key>, limits: Limits, tokens: u64, cost: u64) -> Result<Seat, Error> {
        let now = Instant::now();
        let (day, month) = periods();
        let mut books = self.lock();
        // Only a new name needs a place, so only then is the whole book looked through.
        if books.groups.len() >= MAX_GROUPS && keys.iter().any(|key| !books.groups.contains_key(key)) {
            prune(&mut books.groups);
        }
        for key in &keys {
            if !books.groups.contains_key(key) && books.groups.len() >= MAX_GROUPS {
                return Err(busy());
            }
        }
        let id = books.next_id;
        books.next_id = books.next_id.wrapping_add(1);
        for key in &keys {
            let group = books.groups.entry(key.clone()).or_default();
            group.expire(now);
            group.roll(day, month);
            let over_tokens = group.token_sum.saturating_add(tokens) > limits.tokens;
            if group.requests.len() as u64 + 1 > limits.per_minute || over_tokens || group.running + 1 > limits.parallel {
                return Err(quota());
            }
            if group.day_cost.saturating_add(group.pending_cost).saturating_add(cost) > limits.daily_cost
                || group.month_cost.saturating_add(group.pending_cost).saturating_add(cost) > limits.monthly_cost
            {
                return Err(spend());
            }
        }
        for key in &keys {
            let group = books.groups.entry(key.clone()).or_default();
            group.requests.push_back(now);
            group.tokens.push_back((now, id, tokens));
            group.token_sum += tokens;
            group.running += 1;
            group.pending_cost += cost;
        }
        drop(books);
        Ok(Seat { ledger: Arc::clone(self), keys, id, tokens, cost, settled: false })
    }

    fn lock(&self) -> MutexGuard<'_, Books> {
        // A panic while the book is open leaves the counts valid, so a poisoned lock is used.
        self.books.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends one reservation: the seat leaves the groups, and the real usage is charged.
    fn settle(&self, keys: &[Key], id: u64, reserved: (u64, u64), actual: (u64, u64)) {
        let now = Instant::now();
        let (day, month) = periods();
        let mut books = self.lock();
        for key in keys {
            let Some(group) = books.groups.get_mut(key) else { continue };
            group.expire(now);
            group.roll(day, month);
            if let Some(slot) = group.tokens.iter_mut().find(|(_, slot, _)| *slot == id) {
                group.token_sum = group.token_sum.saturating_sub(slot.2).saturating_add(actual.0);
                slot.2 = actual.0;
            }
            group.running = group.running.saturating_sub(1);
            group.pending_cost = group.pending_cost.saturating_sub(reserved.1);
            group.day_cost = group.day_cost.saturating_add(actual.1);
            group.month_cost = group.month_cost.saturating_add(actual.1);
        }
    }
}

/// Drops groups that hold nothing now. A group with spend today or this month stays;
/// the spend of a day or month that is over counts for nothing.
fn prune(groups: &mut HashMap<Key, Group>) {
    let now = Instant::now();
    let (day, month) = periods();
    groups.retain(|_, group| {
        group.expire(now);
        group.roll(day, month);
        !group.idle()
    });
}

/// The day and the month of now, in UTC, as numbers that change at each period.
fn periods() -> (u64, u64) {
    let days = v2_sdk::test::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86_400);
    let (year, month) = civil_month(days);
    (days, year * 12 + u64::from(month))
}

/// Year and month of a day count since 1970 (the civil calendar, UTC).
fn civil_month(days: u64) -> (u64, u32) {
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year.max(0) as u64, month as u32)
}

/// One admitted call. Settle it with the real usage. If it is dropped first, the
/// reservation is charged in full: the usage is then unknown, so the estimate stays.
pub(crate) struct Seat {
    ledger: Arc<Ledger>,
    keys: Vec<Key>,
    id: u64,
    tokens: u64,
    cost: u64,
    settled: bool,
}

impl Seat {
    /// The call ended with this usage (tokens and cost in micro-units).
    pub(crate) fn settle(mut self, tokens: u64, cost: u64) {
        self.settled = true;
        self.ledger.settle(&self.keys, self.id, (self.tokens, self.cost), (tokens, cost));
    }

    /// The call did nothing: the provider refused it before any work. Nothing is charged.
    pub(crate) fn release(self) {
        self.settle(0, 0);
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        if !self.settled {
            self.ledger.settle(&self.keys, self.id, (self.tokens, self.cost), (self.tokens, self.cost));
        }
    }
}

#[cfg(test)]
mod pruning {
    use super::{Group, Key, periods, prune};
    use std::collections::HashMap;

    #[test]
    fn spend_of_a_past_period_does_not_keep_a_group() {
        let (day, month) = periods();
        let mut groups = HashMap::new();
        let spent = |day, month| Group { day, month, day_cost: 1, month_cost: 1, ..Group::default() };
        groups.insert(Key::Tenant("last month".into()), spent(day - 40, month - 1));
        groups.insert(Key::Tenant("today".into()), spent(day, month));
        // Yesterday's spend of this month still counts against the monthly limit.
        groups.insert(Key::Tenant("this month".into()), spent(day - 1, month));
        prune(&mut groups);
        assert!(!groups.contains_key(&Key::Tenant("last month".into())));
        assert_eq!(groups.len(), 2);
    }
}
