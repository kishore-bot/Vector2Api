//! Quotas per tenant and per user, in memory for this worker. A call reserves its
//! worst case before it starts. The seat settles with the real usage; if it is
//! dropped first (cancelled, timed out), it charges the reservation as spent.
//! Requests, tokens and calls at once are counted for each profile, so heavy use of one
//! does not close another. Money is one budget for all profiles: what runs now is
//! reserved here, what was spent stands in `spent.rs`, so a name that does nothing keeps
//! no place here.
//! Each worker counts for itself; the durable ledger comes later.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use v2_sdk::{Error, Host, Level};

use crate::cells::Asker;
use crate::error::{busy, full, quota, spend};
use crate::profile::Limits;
use crate::spent::{MAX_NAMES, Spent};

const WINDOW: Duration = Duration::from_secs(60);
/// The most groups of one minute. Idle ones are dropped first; if none is idle, a new one is refused.
const MAX_GROUPS: usize = 65_536;
/// The book is looked through when it doubled since the last time, not below this size.
const SWEEP: usize = 1024;
/// And at most this often: a full book takes about 12 ms, in which no other call gets
/// on, and each new name asks for it.
const LOOK: Duration = Duration::from_secs(1);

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

/// What one group does with one profile.
#[derive(Default)]
struct Lane {
    requests: VecDeque<Instant>,
    /// (time, reservation id, tokens). The tokens are replaced when the call settles.
    tokens: VecDeque<(Instant, u64, u64)>,
    token_sum: u64,
    running: u64,
}

#[derive(Default)]
struct Group {
    /// By the name of the profile: at most as many as the settings name.
    lanes: HashMap<String, Lane>,
    pending_cost: u64,
}

impl Lane {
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

    fn idle(&self) -> bool {
        self.running == 0 && self.requests.is_empty() && self.tokens.is_empty()
    }
}

impl Group {
    fn idle(&self) -> bool {
        self.lanes.is_empty() && self.pending_cost == 0
    }
}

#[derive(Default)]
struct Books {
    groups: HashMap<Key, Group>,
    spent: Spent,
    /// When the book was last looked through, and the size that asks for the next time.
    looked: Option<Instant>,
    sweep_at: usize,
    next_id: u64,
}

/// The quota book of one worker. Clone the `Arc` freely.
#[derive(Default)]
pub(crate) struct Ledger {
    books: Mutex<Books>,
    /// For the line that says that the book is full. None in a test.
    host: Option<Host>,
}

impl Ledger {
    pub(crate) fn new(host: Host) -> Self {
        Self { host: Some(host), ..Self::default() }
    }

    /// Reserves one call of `profile` against every group. All groups pass or none is charged.
    pub(crate) fn admit(
        self: &Arc<Self>,
        keys: Vec<Key>,
        profile: &str,
        limits: Limits,
        tokens: u64,
        cost: u64,
    ) -> Result<Seat, Error> {
        let now = Instant::now();
        let (day, month) = periods();
        let mut books = self.lock();
        books.spent.turn(month);
        // Only a new name needs a place, so only then is the whole book looked through.
        let new = keys.iter().filter(|key| !books.groups.contains_key(key)).count();
        if new > 0
            && books.groups.len() + new > books.sweep_at.max(SWEEP)
            && books.looked.is_none_or(|at| now.duration_since(at) >= LOOK)
        {
            books.looked = Some(now);
            books.sweep(now);
        }
        if new > 0 && books.groups.len() + new > MAX_GROUPS {
            return Err(busy());
        }
        // The place for what the call will have cost is kept before it runs.
        if cost > 0 && !books.spent.takes(&keys) {
            let tell = books.spent.tell();
            drop(books);
            if let Some(host) = self.host.as_ref().filter(|_| tell) {
                host.log(Level::Warn, &format!(
                    "ai: {MAX_NAMES} tenants and users have spent money in this month, the most that one worker keeps, \
                     so new ones are refused until the month ends"
                ));
            }
            return Err(full());
        }
        let id = books.next_id;
        books.next_id = books.next_id.wrapping_add(1);
        for key in &keys {
            let (today, this_month) = books.spent.of(key, day);
            let mut pending = 0;
            if let Some(group) = books.groups.get_mut(key) {
                pending = group.pending_cost;
                if let Some(lane) = group.lanes.get_mut(profile) {
                    lane.expire(now);
                }
            }
            let (calls, held, running) = books
                .groups
                .get(key)
                .and_then(|group| group.lanes.get(profile))
                .map_or((0, 0, 0), |lane| (lane.requests.len() as u64, lane.token_sum, lane.running));
            if calls + 1 > limits.per_minute || held.saturating_add(tokens) > limits.tokens || running + 1 > limits.parallel {
                return Err(quota());
            }
            let wanted = pending.saturating_add(cost);
            if today.saturating_add(wanted) > limits.daily_cost || this_month.saturating_add(wanted) > limits.monthly_cost {
                return Err(spend());
            }
        }
        for key in &keys {
            if cost > 0 {
                books.spent.add(key, day, 0);
            }
            let group = books.groups.entry(key.clone()).or_default();
            group.pending_cost += cost;
            let lane = group.lanes.entry(profile.to_owned()).or_default();
            lane.requests.push_back(now);
            lane.tokens.push_back((now, id, tokens));
            lane.token_sum += tokens;
            lane.running += 1;
        }
        drop(books);
        Ok(Seat { ledger: Arc::clone(self), keys, profile: profile.to_owned(), id, tokens, cost, settled: false })
    }

    fn lock(&self) -> MutexGuard<'_, Books> {
        // A panic while the book is open leaves the counts valid, so a poisoned lock is used.
        self.books.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends one reservation: the seat leaves the groups, and the real usage is charged.
    fn settle(&self, keys: &[Key], profile: &str, id: u64, reserved: (u64, u64), actual: (u64, u64)) {
        let now = Instant::now();
        let (day, month) = periods();
        let mut books = self.lock();
        books.spent.turn(month);
        for key in keys {
            if actual.1 > 0 {
                books.spent.add(key, day, actual.1);
            }
            let Some(group) = books.groups.get_mut(key) else { continue };
            if let Some(lane) = group.lanes.get_mut(profile) {
                lane.expire(now);
                if let Some(slot) = lane.tokens.iter_mut().find(|(_, slot, _)| *slot == id) {
                    lane.token_sum = lane.token_sum.saturating_sub(slot.2).saturating_add(actual.0);
                    slot.2 = actual.0;
                }
                lane.running = lane.running.saturating_sub(1);
            }
            group.pending_cost = group.pending_cost.saturating_sub(reserved.1);
        }
    }
}

impl Books {
    /// Drops the groups that hold nothing now, and gives their memory back.
    fn sweep(&mut self, now: Instant) {
        self.groups.retain(|_, group| {
            group.lanes.retain(|_, lane| {
                lane.expire(now);
                !lane.idle()
            });
            !group.idle()
        });
        self.sweep_at = (self.groups.len() * 2).clamp(SWEEP, MAX_GROUPS);
        self.groups.shrink_to(self.sweep_at);
    }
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
    profile: String,
    id: u64,
    tokens: u64,
    cost: u64,
    settled: bool,
}

impl Seat {
    /// The call ended with this usage (tokens and cost in micro-units).
    pub(crate) fn settle(mut self, tokens: u64, cost: u64) {
        self.settled = true;
        self.ledger.settle(&self.keys, &self.profile, self.id, (self.tokens, self.cost), (tokens, cost));
    }

    /// The call did nothing: the provider refused it before any work. Nothing is charged.
    pub(crate) fn release(self) {
        self.settle(0, 0);
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        if !self.settled {
            self.ledger.settle(&self.keys, &self.profile, self.id, (self.tokens, self.cost), (self.tokens, self.cost));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Instant, Key, LOOK, Ledger, MAX_GROUPS, WINDOW};
    use crate::profile::Limits;

    const WIDE: Limits = Limits { per_minute: 1000, tokens: 1_000_000, parallel: 100, daily_cost: 1_000_000, monthly_cost: 10_000_000 };

    /// As if a minute had gone by: no call of before counts for a limit of a minute.
    fn a_minute_later(ledger: &Ledger) {
        let mut books = ledger.lock();
        books.looked = None;
        for lane in books.groups.values_mut().flat_map(|group| group.lanes.values_mut()) {
            lane.requests.iter_mut().for_each(|at| *at -= WINDOW);
            lane.tokens.iter_mut().for_each(|(at, _, _)| *at -= WINDOW);
        }
    }

    #[test]
    fn who_spent_money_earlier_takes_no_place_from_a_new_name() {
        let ledger = Arc::new(Ledger::default());
        let call = |name: String| ledger.admit(vec![Key::Tenant(name)], "p", WIDE, 10, 5);
        for n in 0..MAX_GROUPS {
            call(format!("t{n}")).expect("a free place").settle(10, 5);
        }
        a_minute_later(&ledger);
        assert!(call("new".into()).is_ok());
    }

    #[test]
    fn a_budget_holds_after_the_group_is_gone() {
        let ledger = Arc::new(Ledger::default());
        let tight = Limits { daily_cost: 100, monthly_cost: 100, ..WIDE };
        let ann = || Key::of(Some(&crate::cells::Asker { tenant: "shop".into(), user: "ann".into() }));
        ledger.admit(ann(), "p", tight, 10, 60).expect("in the budget").settle(10, 60);
        a_minute_later(&ledger);
        ledger.lock().sweep(Instant::now());
        assert!(ledger.lock().groups.is_empty());
        assert!(ledger.admit(ann(), "p", tight, 10, 41).is_err());
        // A refused call leaves nothing behind, and one that runs is not swept away.
        assert!(ledger.lock().groups.is_empty());
        let running = ledger.admit(ann(), "p", tight, 10, 40).expect("the rest of the budget");
        a_minute_later(&ledger);
        ledger.lock().sweep(Instant::now());
        assert_eq!(ledger.lock().groups.len(), 2);
        assert!(ledger.admit(ann(), "p", tight, 10, 1).is_err(), "its cost is still reserved");
        running.release();
        assert!(ledger.admit(ann(), "p", tight, 10, 40).is_ok());
    }

    #[test]
    fn a_full_book_is_not_looked_through_for_each_new_name() {
        let ledger = Arc::new(Ledger::default());
        let call = |name: String| ledger.admit(vec![Key::Tenant(name)], "p", WIDE, 10, 5);
        for n in 0..MAX_GROUPS {
            drop(call(format!("t{n}")).expect("a free place"));
        }
        ledger.lock().looked = None;
        let first = Instant::now();
        assert!(call("new".into()).is_err());
        let looked = ledger.lock().looked.expect("the full book was looked through");
        for n in 0..100 {
            assert!(call(format!("new{n}")).is_err());
        }
        // Unless the computer stood still for a second, nobody looked again.
        assert!(ledger.lock().looked == Some(looked) || first.elapsed() >= LOOK);
        // Who is in the book goes on.
        assert!(call("t7".into()).is_ok());
    }
}
