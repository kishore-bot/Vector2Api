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
}

/// Limits that every tenant has for itself. `None` means no limit.
#[derive(Debug, Clone, Copy, Default)]
pub struct TenantLimits {
    pub inflight: Option<usize>,
    /// Requests per second, and how many may come at once.
    pub rate: Option<(f64, u32)>,
}

/// The state of `TenantLimits` for each known tenant.
#[derive(Debug)]
pub struct Tenants {
    start: Instant,
    each: Vec<(Option<Arc<Gate>>, Option<Rate>)>,
    names: Option<Mutex<HashMap<Box<str>, u32>>>,
}

const DYNAMIC_TENANTS: usize = 4096;

/// Why a tenant has to wait, and for how long at least.
#[derive(Debug, PartialEq, Eq)]
pub struct Wait(pub Duration);

impl Tenants {
    pub fn new(count: usize, limits: TenantLimits) -> Self {
        let one = || {
            (
                limits.inflight.map(Gate::new),
                limits.rate.map(|(rate, burst)| Rate::new(rate, burst)),
            )
        };
        Self {
            start: Instant::now(),
            each: std::iter::repeat_with(one).take(count).collect(),
            names: None,
        }
    }

    /// Reserves up to 4096 distinct named limit slots when limits are enabled.
    pub fn dynamic(limits: TenantLimits) -> Self {
        if limits.inflight.is_none() && limits.rate.is_none() {
            return Self::new(0, limits);
        }
        Self {
            names: Some(Mutex::default()),
            ..Self::new(DYNAMIC_TENANTS, limits)
        }
    }

    /// Applies limits to a verified tenant name, refusing new names at capacity.
    pub fn enter_named(&self, name: &str) -> Result<Option<Permit>, Wait> {
        match self.slot(name)? {
            Some(slot) => self.enter(slot),
            None => Ok(None),
        }
    }

    /// `take_rate` for a verified tenant name.
    pub fn take_rate_named(&self, name: &str) -> Result<(), Wait> {
        match self.slot(name)? {
            Some(slot) => self.take_rate(slot),
            None => Ok(()),
        }
    }

    /// The place of a name in the table. None: the limits are not by name.
    fn slot(&self, name: &str) -> Result<Option<u32>, Wait> {
        let Some(names) = &self.names else {
            return Ok(None);
        };
        let mut names = names.lock().map_err(|_| Wait(Duration::ZERO))?;
        let slot = match names.get(name) {
            Some(&slot) => slot,
            None if names.len() < self.each.len() => {
                let slot = names.len() as u32;
                names.insert(name.into(), slot);
                slot
            }
            None => return Err(Wait(Duration::ZERO)),
        };
        Ok(Some(slot))
    }

    /// Takes one request of the tenant's rate and no place. A module call uses it:
    /// the request that asks already holds the place for the same tenant.
    pub fn take_rate(&self, tenant: u32) -> Result<(), Wait> {
        let Some((_, rate)) = self.each.get(tenant as usize) else {
            return Ok(());
        };
        if let Some(rate) = rate {
            rate.take(self.start.elapsed()).map_err(Wait)?;
        }
        Ok(())
    }

    /// The place is checked first, so that a refused request does not use up
    /// the rate.
    pub fn enter(&self, tenant: u32) -> Result<Option<Permit>, Wait> {
        let Some((gate, rate)) = self.each.get(tenant as usize) else {
            return Ok(None);
        };
        let permit = match gate {
            Some(gate) => Some(gate.enter().ok_or(Wait(Duration::ZERO))?),
            None => None,
        };
        if let Some(rate) = rate {
            rate.take(self.start.elapsed()).map_err(Wait)?;
        }
        Ok(permit)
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

    #[test]
    fn dynamic_limits_preserve_tenant_slots_and_fail_closed_at_capacity() {
        let tenants = Tenants::dynamic(TenantLimits {
            inflight: Some(1),
            rate: None,
        });
        let blue = tenants.enter_named("blue").unwrap().unwrap();
        assert!(tenants.enter_named("blue").is_err());
        for n in 1..DYNAMIC_TENANTS {
            assert!(tenants.enter_named(&n.to_string()).unwrap().is_some());
        }
        assert!(tenants.enter_named("green").is_err());
        assert!(tenants.enter_named("blue").is_err());
        drop(blue);
        assert!(tenants.enter_named("blue").unwrap().is_some());

        let unlimited = Tenants::dynamic(TenantLimits::default());
        assert!(unlimited.names.is_none());
        assert!(unlimited.enter_named("blue").unwrap().is_none());
    }
}
