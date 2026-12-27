//! Bounded sampling of WAL progress for configured physical standbys.

use std::collections::VecDeque;
use std::net::Ipv6Addr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use v2_db::driver::ReplicaWatch;
use v2_sdk::{Host, Level};

use crate::pool::{Lease, Pool};
use crate::settings::{Settings, Tls};

const MAX_REPLICAS: usize = 32;
const POLL: Duration = Duration::from_millis(250);
const PROBE: Duration = Duration::from_secs(1);
const FRESH: Duration = Duration::from_secs(2);
const RETAINED: usize = 14_402;

const FRONTIER: &str = "SELECT pg_catalog.pg_current_wal_flush_lsn()::text";
const HEALTH: &str = "SELECT pg_catalog.pg_is_in_recovery(),     EXISTS (SELECT FROM pg_catalog.pg_stat_wal_receiver WHERE pid IS NOT NULL),     pg_catalog.pg_last_wal_receive_lsn()::text, pg_catalog.pg_last_wal_replay_lsn()::text";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub(crate) host: String,
    pub(crate) port: u16,
}

pub(crate) fn endpoints(input: &str) -> Result<Vec<Endpoint>, String> {
    let mut found = Vec::new();
    for text in input.lines() {
        let bad = || "replicas needs distinct host or host:port values; use brackets for IPv6".to_owned();
        let (host, port) = if let Some(bracketed) = text.strip_prefix('[') {
            let (address, tail) = bracketed.split_once(']').ok_or_else(bad)?;
            let host: Ipv6Addr = address.parse().map_err(|_| bad())?;
            let port = if tail.is_empty() { "5432" } else { tail.strip_prefix(':').ok_or_else(bad)? };
            (host.to_string(), port)
        } else {
            let (host, port) = text.split_once(':').unwrap_or((text, "5432"));
            if host.is_empty() || host.len() > 253
                || !host.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            {
                return Err(bad());
            }
            (host.to_ascii_lowercase(), port)
        };
        let port = port.parse::<u16>().ok().filter(|port| *port > 0).ok_or_else(bad)?;
        let endpoint = Endpoint { host, port };
        if found.contains(&endpoint) || found.len() == MAX_REPLICAS {
            return Err("replicas takes at most 32 distinct endpoints".into());
        }
        found.push(endpoint);
    }
    Ok(found)
}

fn lsn(value: &str) -> Option<u64> {
    let (hi, lo) = value.split_once('/')?;
    let hi = u32::from_str_radix(hi, 16).ok()?;
    let lo = u32::from_str_radix(lo, 16).ok()?;
    Some((u64::from(hi) << 32) | u64::from(lo))
}

#[derive(Default)]
struct Lag {
    available: Option<bool>,
    pending: VecDeque<(Instant, u64)>,
}

impl Lag {
    fn measure(&mut self, received: u64, replayed: u64, allowed: Duration, now: Instant) -> bool {
        while self.pending.front().is_some_and(|&(_, point)| point <= replayed) {
            self.pending.pop_front();
        }
        if replayed >= received {
            self.pending.clear();
            return true;
        }
        // Keep the first unseen point even if a full hour of samples accumulated.
        if self.pending.len() < RETAINED && self.pending.back().is_none_or(|&(_, point)| received > point) {
            self.pending.push_back((now, received));
        }
        self.available == Some(true)
            && self.pending.front().is_some_and(|&(since, _)| now.duration_since(since) < allowed)
    }
}

struct Copy {
    pool: Pool,
    /// Milliseconds from the group start. Zero is unavailable.
    expires: AtomicU64,
}

pub(crate) struct Replicas {
    primary: Arc<Pool>,
    copies: Box<[Copy]>,
    lag: Duration,
    since: Instant,
    next: AtomicUsize,
    watching: AtomicBool,
    log: Option<Host>,
}

impl Replicas {
    pub(crate) fn new(primary: Arc<Pool>, settings: &Settings, log: Option<Host>) -> Result<Option<Arc<Self>>, String> {
        if settings.replicas.is_empty() || settings.replica_max_lag.is_zero() {
            return Ok(None);
        }
        let mut copies = Vec::with_capacity(settings.replicas.len());
        let mut each = settings.clone();
        each.replicas.clear();
        each.pool = each.pool.min(4);
        for endpoint in &settings.replicas {
            each.host.clone_from(&endpoint.host);
            each.port = endpoint.port;
            if each.tls == Tls::Off && !each.is_local() {
                return Err("remote replicas need TLS. Use tls = \"auto\"".into());
            }
            let pool = Pool::read_only(&each)?;
            copies.push(Copy { pool, expires: AtomicU64::new(0) });
        }
        Ok(Some(Arc::new(Self {
            primary, copies: copies.into_boxed_slice(), lag: settings.replica_max_lag,
            since: Instant::now(), next: AtomicUsize::new(0), watching: AtomicBool::new(false), log,
        })))
    }

    fn millis(&self, at: Instant) -> u64 {
        u64::try_from(at.duration_since(self.since).as_millis()).unwrap_or(u64::MAX)
    }

    /// Starts the sampler on the module runtime on first use. The first request
    /// uses primary until a sample proves a standby is current.
    pub(crate) fn start(self: &Arc<Self>) -> Option<ReplicaWatch> {
        if self.watching.swap(true, Relaxed) {
            return None;
        }
        let guard = Watching(Arc::downgrade(self));
        Some(Box::pin(async move {
            watch(&guard.0).await;
            drop(guard);
        }))
    }

    pub(crate) async fn lease(&self) -> Option<(usize, Lease)> {
        let index = self.next.fetch_add(1, Relaxed) % self.copies.len();
        let now = self.millis(Instant::now());
        for offset in 0..self.copies.len() {
            let at = (index + offset) % self.copies.len();
            let copy = &self.copies[at];
            if copy.expires.load(Relaxed) <= now {
                continue;
            }
            if let Ok(Ok(lease)) = tokio::time::timeout(POLL, copy.pool.lease()).await
                && copy.expires.load(Relaxed) > self.millis(Instant::now())
            {
                return Some((at, lease));
            }
            self.unavailable(at);
            // A failed replica never makes the request wait for the other pools.
            break;
        }
        None
    }

    pub(crate) fn unavailable(&self, index: usize) {
        self.copies[index].expires.store(0, Relaxed);
    }
}

/// The SDK may refuse to start the monitor if all background places are full.
struct Watching(Weak<Replicas>);

impl Drop for Watching {
    fn drop(&mut self) {
        if let Some(group) = self.0.upgrade() {
            group.watching.store(false, Relaxed);
        }
    }
}

async fn watch(group: &Weak<Replicas>) {
    let mut lag = Vec::new();
    loop {
        let Some(current) = group.upgrade() else { return };
        lag.resize_with(current.copies.len(), Lag::default);
        sample(&current, &mut lag).await;
        drop(current);
        tokio::time::sleep(POLL).await;
    }
}

async fn sample(group: &Replicas, lag: &mut [Lag]) {
    let started = Instant::now();
    let frontier = tokio::time::timeout(PROBE, frontier(&group.primary)).await.ok().flatten();
    let samples = join_all(group.copies.iter().map(|copy| async {
        match frontier {
            Some(_) => tokio::time::timeout(PROBE, health(&copy.pool)).await.ok().flatten(),
            None => None,
        }
    })).await;
    let now = Instant::now();
    for (index, (sample, state)) in samples.into_iter().zip(lag).enumerate() {
        let healthy = match (frontier, sample) {
            (Some(primary), Some((received, replayed))) => state.measure(received.max(primary), replayed, group.lag, started),
            _ => {
                state.pending.clear();
                false
            }
        };
        let expiry = if healthy {
            let fresh = started + FRESH.min(group.lag);
            group.millis(state.pending.front().map_or(fresh, |&(since, _)| fresh.min(since + group.lag)))
        } else {
            0
        };
        let healthy = expiry > group.millis(now);
        group.copies[index].expires.store(if healthy { expiry } else { 0 }, Relaxed);
        if let Some(host) = group.log
            && state.available != Some(healthy)
            && (!healthy || state.available.is_some())
        {
            let text = if healthy { "available again" } else { "unavailable or behind. Using primary" };
            host.log(Level::Warn, &format!("database replica {} {text}", index + 1));
        }
        state.available = Some(healthy);
    }
}

async fn frontier(pool: &Pool) -> Option<u64> {
    let mut lease = pool.lease().await.ok()?;
    let row = lease.conn().client().query_one(FRONTIER, &[]).await.ok()?;
    let value: String = row.try_get(0).ok()?;
    lease.release().await;
    lsn(&value)
}

async fn health(pool: &Pool) -> Option<(u64, u64)> {
    let mut lease = pool.lease().await.ok()?;
    let row = lease.conn().client().query_one(HEALTH, &[]).await.ok()?;
    let standby: bool = row.try_get(0).ok()?;
    let connected: bool = row.try_get(1).ok()?;
    let received: Option<String> = row.try_get(2).ok()?;
    let replayed: Option<String> = row.try_get(3).ok()?;
    lease.release().await;
    if !standby || !connected {
        return None;
    }
    Some((lsn(&received?)?, lsn(&replayed?)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_endpoints_and_reads_unsigned_wal_positions() {
        assert_eq!(endpoints("[::1]:5433\nDb.local").expect("valid")[0].port, 5433);
        assert!(endpoints("host\nHOST:5432").is_err());
        assert!(endpoints("[::1]:0").is_err());
        assert!(endpoints("user@host").is_err());
        assert_eq!(lsn("1/F"), Some(0x1_0000_000f));
        assert_eq!(lsn("FFFFFFFF/FFFFFFFF"), Some(u64::MAX));
        assert_eq!(lsn("1/100000000"), None);
    }

    #[test]
    fn lag_is_the_age_of_the_oldest_unreplayed_sample() {
        let now = Instant::now();
        let limit = Duration::from_secs(1);
        let mut lag = Lag::default();
        assert!(lag.measure(1, 1, limit, now));
        lag.available = Some(true);
        assert!(lag.measure(2, 1, limit, now));
        assert!(!lag.measure(20, 1, limit, now + limit));
        lag.available = Some(false);
        assert!(!lag.measure(20, 2, limit, now + limit));
        assert!(lag.measure(20, 20, limit, now + limit));
    }
}
