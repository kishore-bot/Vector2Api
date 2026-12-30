//! Admission: how much work one unit or one tenant may have at the same time,
//! and how fast a tenant may send requests.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A number of places. Each one is given back when its permit is dropped.
#[derive(Debug)]
pub struct Gate {
    max: usize,
    used: AtomicUsize,
}

impl Gate {
    pub fn new(max: usize) -> Arc<Self> {
        Arc::new(Self {
            max,
            used: AtomicUsize::new(0),
        })
    }

    /// Takes a place, or returns `None` when all are taken.
    pub fn enter(self: &Arc<Self>) -> Option<Permit> {
        self.used
            .try_update(Relaxed, Relaxed, |used| {
                (used < self.max).then_some(used + 1)
            })
            .ok()?;
        Some(Permit(self.clone()))
    }

    pub fn used(&self) -> usize {
        self.used.load(Relaxed)
    }
}

/// One place in a `Gate`.
#[derive(Debug)]
pub struct Permit(Arc<Gate>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.used.fetch_sub(1, Relaxed);
    }
}

/// A steady rate with room for a burst (the "generic cell rate algorithm").
///
/// It needs one number: the time at which the next request would be exactly on
/// schedule. A request may come earlier than that by the length of the burst.
#[derive(Debug)]
pub struct Rate {
    /// Nanoseconds between two requests at the steady rate.
    interval: u64,
    /// How much earlier than on schedule a request may come.
    early: u64,
    on_schedule: AtomicU64,
}

impl Rate {
    /// `burst` requests may come at once. Both numbers are at least 1 in effect.
    pub fn new(per_second: f64, burst: u32) -> Self {
        // The cast saturates, so a very slow rate becomes a very long interval.
        let interval = ((1e9 / per_second) as u64).max(1);
        Self {
            interval,
            early: interval.saturating_mul(u64::from(burst.max(1) - 1)),
            on_schedule: AtomicU64::new(0),
        }
    }

    /// `now` counts from any fixed moment. An `Err` says how long to wait.
    pub fn take(&self, now: Duration) -> Result<(), Duration> {
        let now = u64::try_from(now.as_nanos()).unwrap_or(u64::MAX);
        self.on_schedule
            .try_update(Relaxed, Relaxed, |next| {
                let next = next.max(now);
                (next - now <= self.early).then(|| next.saturating_add(self.interval))
            })
            .map(drop)
            .map_err(|next| Duration::from_nanos(next - now - self.early))
    }

    /// The whole burst may come: nothing is left of earlier requests.
    fn full(&self, now: Duration) -> bool {
        u128::from(self.on_schedule.load(Relaxed)) <= now.as_nanos()
    }
}

/// Limits that every tenant has for itself. `None` means no limit.
#[derive(Debug, Clone, Copy, Default)]
pub struct TenantLimits {
    pub inflight: Option<usize>,
    /// Requests per second, and how many may come at once.
    pub rate: Option<(f64, u32)>,
}

/// What one tenant has used of its limits.
#[derive(Debug)]
struct Used {
    gate: Option<Arc<Gate>>,
    rate: Option<Rate>,
}

impl Used {
    fn new(limits: &TenantLimits) -> Self {
        Self {
            gate: limits.inflight.map(Gate::new),
            rate: limits.rate.map(|(rate, burst)| Rate::new(rate, burst)),
        }
    }

    /// The place is checked first, so that a refused request does not use up
    /// the rate.
    fn enter(&self, now: Duration) -> Result<Option<Permit>, Wait> {
        let permit = match &self.gate {
            Some(gate) => Some(gate.enter().ok_or(Wait(Duration::ZERO))?),
            None => None,
        };
        self.take_rate(now)?;
        Ok(permit)
    }

    fn take_rate(&self, now: Duration) -> Result<(), Wait> {
        self.rate.as_ref().map_or(Ok(()), |rate| rate.take(now).map_err(Wait))
    }

    /// Nothing runs and the whole rate is back: a new one would be the same.
    fn unused(&self, now: Duration) -> bool {
        self.gate.as_ref().is_none_or(|gate| gate.used() == 0)
            && self.rate.as_ref().is_none_or(|rate| rate.full(now))
    }
}

/// The tenants that have come by name.
#[derive(Debug)]
struct Names {
    known: HashMap<Box<str>, Arc<Used>>,
    /// With so many names the unused ones are looked for.
    clean_at: usize,
    /// Not before this moment again, after a search in a full table.
    not_before: Duration,
}

/// The first search for unused names. Later ones come at twice what was left, so
/// a name costs the same with few and with many.
const FIRST_CLEAN: usize = 4096;
/// Tenants that may be busy at once in one worker. More are told to wait.
const MOST_NAMES: usize = 65_536;
/// Between two searches in a table that is full of busy tenants.
const CLEAN_PAUSE: Duration = Duration::from_secs(1);

impl Names {
    fn used(&mut self, name: &str, limits: &TenantLimits, now: Duration) -> Result<Arc<Used>, Wait> {
        if let Some(used) = self.known.get(name) {
            return Ok(used.clone());
        }
        if self.known.len() >= self.clean_at && now >= self.not_before {
            // One that a request holds right now, between here and its place, stays.
            self.known.retain(|_, used| Arc::strong_count(used) > 1 || !used.unused(now));
            self.clean_at = (self.known.len() * 2).clamp(FIRST_CLEAN, MOST_NAMES);
            if self.known.len() >= MOST_NAMES {
                self.not_before = now + CLEAN_PAUSE;
            }
        }
        if self.known.len() >= MOST_NAMES {
            return Err(Wait(CLEAN_PAUSE));
        }
        let used = Arc::new(Used::new(limits));
        self.known.insert(name.into(), used.clone());
        Ok(used)
    }
}

/// The state of `TenantLimits` for each tenant.
#[derive(Debug)]
pub struct Tenants {
    start: Instant,
    limits: TenantLimits,
    /// Those that have a number.
    each: Vec<Used>,
    /// Those that have a name. None: the limits are not by name.
    names: Option<Mutex<Names>>,
}

/// Why a tenant has to wait, and for how long at least.
#[derive(Debug, PartialEq, Eq)]
pub struct Wait(pub Duration);

impl Tenants {
    pub fn new(count: usize, limits: TenantLimits) -> Self {
        Self {
            start: Instant::now(),
            limits,
            each: std::iter::repeat_with(|| Used::new(&limits)).take(count).collect(),
            names: None,
        }
    }

    /// Limits for tenants by name. A name is kept while it is busy or its rate is
    /// not full again, and forgotten later, so any number may come.
    pub fn dynamic(limits: TenantLimits) -> Self {
        let on = limits.inflight.is_some() || limits.rate.is_some();
        let names = || Names { known: HashMap::new(), clean_at: FIRST_CLEAN, not_before: Duration::ZERO };
        Self { names: on.then(|| Mutex::new(names())), ..Self::new(0, limits) }
    }

    /// Applies limits to a verified tenant name.
    pub fn enter_named(&self, name: &str) -> Result<Option<Permit>, Wait> {
        let now = self.start.elapsed();
        self.used(name, now)?.map_or(Ok(None), |used| used.enter(now))
    }

    /// `take_rate` for a verified tenant name.
    pub fn take_rate_named(&self, name: &str) -> Result<(), Wait> {
        let now = self.start.elapsed();
        self.used(name, now)?.map_or(Ok(()), |used| used.take_rate(now))
    }

    fn used(&self, name: &str, now: Duration) -> Result<Option<Arc<Used>>, Wait> {
        let Some(names) = &self.names else {
            return Ok(None);
        };
        let mut names = names.lock().map_err(|_| Wait(Duration::ZERO))?;
        names.used(name, &self.limits, now).map(Some)
    }

    /// Takes one request of the tenant's rate and no place. A module call uses it:
    /// the request that asks already holds the place for the same tenant.
    pub fn take_rate(&self, tenant: u32) -> Result<(), Wait> {
        self.each.get(tenant as usize).map_or(Ok(()), |used| used.take_rate(self.start.elapsed()))
    }

    pub fn enter(&self, tenant: u32) -> Result<Option<Permit>, Wait> {
        self.each.get(tenant as usize).map_or(Ok(None), |used| used.enter(self.start.elapsed()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_gate_gives_places_back() {
        let gate = Gate::new(2);
        let first = gate.enter().unwrap();
        let _second = gate.enter().unwrap();
        assert!(gate.enter().is_none());
        drop(first);
        assert!(gate.enter().is_some());
        assert_eq!(gate.used(), 1);
        assert!(Gate::new(0).enter().is_none());
    }

    #[test]
    fn a_gate_never_lets_too_many_in_from_many_threads() {
        let gate = Gate::new(3);
        let most = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..20_000 {
                        if let Some(_permit) = gate.enter() {
                            most.fetch_max(gate.used(), Relaxed);
                        }
                    }
                });
            }
        });
        assert!(most.load(Relaxed) <= 3);
        assert_eq!(gate.used(), 0);
    }

    #[test]
    fn a_rate_allows_the_burst_and_then_the_steady_speed() {
        // One every 100 ms, three at once.
        let rate = Rate::new(10.0, 3);
        for _ in 0..3 {
            assert_eq!(rate.take(MS * 1000), Ok(()));
        }
        assert_eq!(rate.take(MS * 1000), Err(MS * 100));
        assert_eq!(rate.take(MS * 1040), Err(MS * 60));
        assert_eq!(rate.take(MS * 1100), Ok(()));
        assert_eq!(rate.take(MS * 1100), Err(MS * 100));
        // A long pause gives back the burst and nothing more.
        for _ in 0..3 {
            assert_eq!(rate.take(MS * 60_000), Ok(()));
        }
        assert!(rate.take(MS * 60_000).is_err());
    }

    #[test]
    fn a_rate_is_exact_over_time() {
        let rate = Rate::new(1000.0, 1);
        let allowed = (0..100_000u32)
            .filter(|i| rate.take(Duration::from_micros(u64::from(*i) * 10)).is_ok())
            .count();
        // One second at 1000 per second.
        assert_eq!(allowed, 1000);
    }

    #[test]
    fn tenants_do_not_share_their_limits() {
        let tenants = Tenants::new(
            2,
            TenantLimits {
                inflight: Some(1),
                rate: Some((0.001, 2)),
            },
        );
        let permit = tenants.enter(0).unwrap();
        // No place left. This must not count against the rate.
        for _ in 0..10 {
            assert_eq!(tenants.enter(0).unwrap_err(), Wait(Duration::ZERO));
        }
        assert!(tenants.enter(1).is_ok());
        drop(permit);
        assert!(tenants.enter(0).is_ok());
        // The place is free again, but both requests of the burst are used.
        assert!(tenants.enter(0).unwrap_err().0 > Duration::from_secs(900));
    }

    fn by_name(inflight: Option<usize>, rate: Option<(f64, u32)>) -> Tenants {
        Tenants::dynamic(TenantLimits { inflight, rate })
    }

    #[test]
    fn any_number_of_tenants_may_come_one_after_the_other() {
        for tenants in [by_name(Some(1), None), by_name(Some(1), Some((1e9, 1))), by_name(None, Some((1e9, 1)))] {
            for n in 0..200_000 {
                assert!(tenants.enter_named(&n.to_string()).is_ok(), "tenant {n}");
            }
        }
    }

    #[test]
    fn a_tenant_with_a_running_request_is_never_forgotten() {
        let tenants = by_name(Some(1), None);
        let blue = tenants.enter_named("blue").unwrap().unwrap();
        for n in 0..200_000 {
            assert!(tenants.enter_named(&n.to_string()).is_ok(), "tenant {n}");
        }
        assert!(tenants.enter_named("blue").is_err(), "its one place is taken");
        drop(blue);
        assert!(tenants.enter_named("blue").unwrap().is_some());
    }

    #[test]
    fn a_tenant_does_not_get_its_rate_back_by_being_forgotten() {
        // Two requests at once, then one in 1000 seconds.
        let tenants = by_name(None, Some((0.001, 2)));
        assert!(tenants.take_rate_named("blue").is_ok() && tenants.enter_named("blue").is_ok());
        for n in 0..20_000 {
            assert!(tenants.enter_named(&n.to_string()).is_ok(), "tenant {n}");
        }
        assert!(tenants.enter_named("blue").unwrap_err().0 > Duration::from_secs(900));
    }

    #[test]
    fn a_table_full_of_busy_tenants_refuses_a_new_one_until_one_is_done() {
        let tenants = by_name(Some(1), None);
        let mut busy: Vec<_> = (0..MOST_NAMES).map(|n| tenants.enter_named(&n.to_string()).unwrap()).collect();
        assert_eq!(tenants.enter_named("green").unwrap_err(), Wait(CLEAN_PAUSE));
        assert!(tenants.enter_named("7").is_err(), "a known one keeps its own limit");
        busy.clear();
        std::thread::sleep(CLEAN_PAUSE);
        assert!(tenants.enter_named("green").unwrap().is_some());
        let kept = tenants.names.as_ref().unwrap().lock().unwrap().known.len();
        assert!(kept < 10, "{kept} names are left");
    }

    #[test]
    fn many_threads_never_get_two_places_of_one_tenant() {
        let tenants = by_name(Some(1), None);
        let inside: Vec<_> = (0..4).map(|_| AtomicUsize::new(0)).collect();
        std::thread::scope(|s| {
            for thread in 0..4 {
                let (tenants, inside) = (&tenants, &inside);
                s.spawn(move || {
                    for n in 0..20_000usize {
                        // Names of its own fill the table, so it is cleaned all the time.
                        let _ = tenants.enter_named(&format!("{thread}-{n}"));
                        if let Ok(Some(_permit)) = tenants.enter_named(["a", "b", "c", "d"][n % 4]) {
                            assert_eq!(inside[n % 4].fetch_add(1, Relaxed), 0);
                            inside[n % 4].fetch_sub(1, Relaxed);
                        }
                    }
                });
            }
        });
    }

    #[test]
    fn limits_that_are_off_keep_no_names() {
        let unlimited = by_name(None, None);
        assert!(unlimited.names.is_none());
        assert!(unlimited.enter_named("blue").unwrap().is_none());
    }
}
