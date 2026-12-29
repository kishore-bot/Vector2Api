//! Each worker publishes a whole, verified snapshot. Request checks never wait
//! for the database or for an administrative write.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use arc_swap::ArcSwapOption;
use aws_lc_rs::digest::{Context, SHA256};
use v2_sdk::Error;

use crate::settings::Defaults;
use crate::store::{DbStore, StoredOverride};
use crate::{invalid, unavailable};

// Tenant -> user (empty for a tenant default) -> flag -> percentage.
// Nested maps allow the hot path to borrow all three strings.
type Overrides = HashMap<String, HashMap<String, Defaults>>;

struct Snapshot {
    version: i64,
    since: Instant,
    rows: Arc<Overrides>,
}

#[derive(Default)]
pub(crate) struct Cache(ArcSwapOption<Snapshot>);

trait Snapshots {
    async fn version(&self) -> Result<i64, Error>;
    async fn snapshot(&self) -> Result<(i64, Vec<StoredOverride>), Error>;
}

impl Snapshots for DbStore {
    async fn version(&self) -> Result<i64, Error> {
        DbStore::version(self).await
    }

    async fn snapshot(&self) -> Result<(i64, Vec<StoredOverride>), Error> {
        DbStore::snapshot(self).await
    }
}

impl Cache {
    pub async fn refresh(&self, store: &DbStore, defaults: &Defaults) -> Result<(), Error> {
        self.refresh_from(store, defaults).await
    }

    /// Only the renewal task publishes after startup. A failure leaves both
    /// the old values and their original timestamp untouched.
    async fn refresh_from(&self, store: &impl Snapshots, defaults: &Defaults) -> Result<(), Error> {
        let since = Instant::now();
        if let Some(last) = self.0.load_full()
            && store.version().await? == last.version
        {
            self.0.store(Some(Arc::new(Snapshot {
                version: last.version, since, rows: last.rows.clone(),
            })));
            return Ok(());
        }
        let (version, rows) = store.snapshot().await?;
        self.publish(defaults, since, version, rows)
    }

    fn publish(&self, defaults: &Defaults, since: Instant, version: i64, changes: Vec<StoredOverride>) -> Result<(), Error> {
        let mut rows = Overrides::new();
        for StoredOverride { tenant, user, name, value } in changes {
            // The code of this version does not ask for it: the flag was removed, or
            // a newer version runs beside this one. Its overrides wait or are cleared.
            if !defaults.contains_key(&name) {
                continue;
            }
            if tenant.is_empty() || value > 100 {
                return Err(unavailable());
            }
            let flags = rows.entry(tenant).or_default().entry(user).or_default();
            if flags.insert(name, value).is_some() {
                return Err(unavailable());
            }
        }
        self.0.store(Some(Arc::new(Snapshot { version, since, rows: Arc::new(rows) })));
        Ok(())
    }

    pub fn age(&self) -> Result<f64, Error> {
        let held = self.0.load();
        Ok(held.as_ref().ok_or_else(unavailable)?.since.elapsed().as_secs_f64())
    }

    pub fn enabled(&self, defaults: &Defaults, tenant: &str, user: &str, name: &str) -> Result<bool, Error> {
        if tenant.is_empty() {
            return Err(Error::refused("E_FORBIDDEN", "flags require a verified tenant"));
        }
        let default = defaults.get(name).ok_or_else(|| invalid("declare the flag before checking it"))?;
        let held = self.0.load();
        let snapshot = held.as_ref().ok_or_else(unavailable)?;
        let value = snapshot.rows.get(tenant).and_then(|users| {
            let find = |key: &str| users.get(key).and_then(|flags| flags.get(name));
            find(user).or_else(|| find(""))
        }).unwrap_or(default);
        Ok(match *value {
            0 => false,
            100 => true,
            percentage => !user.is_empty() && bucket(name, user) < percentage,
        })
    }
}

// Preserve the 1.0 rollout cohorts, including the separator and byte order.
fn bucket(name: &str, user: &str) -> u8 {
    let mut hash = Context::new(&SHA256);
    hash.update(name.as_bytes());
    hash.update(&[0]);
    hash.update(user.as_bytes());
    let hash = hash.finish();
    let mut first = [0; 8];
    first.copy_from_slice(&hash.as_ref()[..8]);
    (u64::from_be_bytes(first) % 100) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(tenant: &str, user: &str, value: u8) -> StoredOverride {
        StoredOverride { tenant: tenant.into(), user: user.into(), name: "search".into(), value }
    }

    #[test]
    fn ten_thousand_stable_rollouts() {
        let mut counts = [0_usize; 100];
        for i in 0..10_000 {
            let user = format!("user-{i}");
            let n = bucket("search", &user);
            assert_eq!(n, bucket("search", &user));
            counts[usize::from(n)] += 1;
        }
        assert!(counts.into_iter().all(|n| (40..=160).contains(&n)));
    }

    struct Source(Option<(i64, u8)>);

    impl Snapshots for Source {
        async fn version(&self) -> Result<i64, Error> {
            Ok(self.0.ok_or_else(unavailable)?.0)
        }

        async fn snapshot(&self) -> Result<(i64, Vec<StoredOverride>), Error> {
            let (version, value) = self.0.ok_or_else(unavailable)?;
            Ok((version, vec![row("one", "a", value)]))
        }
    }

    #[tokio::test]
    async fn a_second_worker_renews_and_an_outage_keeps_its_snapshot() {
        let defaults = Defaults::from([("search".into(), 0)]);
        let first = Cache::default();
        let second = Cache::default();
        let old = Source(Some((1, 0)));
        let changed = Source(Some((2, 100)));
        first.refresh_from(&old, &defaults).await.expect("first");
        second.refresh_from(&old, &defaults).await.expect("second");
        first.refresh_from(&changed, &defaults).await.expect("change");
        assert_eq!(first.enabled(&defaults, "one", "a", "search"), Ok(true));
        assert_eq!(second.enabled(&defaults, "one", "a", "search"), Ok(false));
        second.refresh_from(&changed, &defaults).await.expect("renewal");
        let before = second.0.load_full().expect("current snapshot");
        assert!(second.refresh_from(&Source(None), &defaults).await.is_err());
        let after = second.0.load_full().expect("last good snapshot");
        assert!(Arc::ptr_eq(&before, &after));
        assert_eq!(second.enabled(&defaults, "one", "a", "search"), Ok(true));
    }

    #[test]
    fn an_override_of_a_removed_flag_does_not_stop_the_app() {
        let defaults = Defaults::from([("other".into(), 100)]);
        let cache = Cache::default();
        cache.publish(&defaults, Instant::now(), 1, vec![row("one", "a", 0)]).expect("the rest is used");
        assert_eq!(cache.enabled(&defaults, "one", "a", "other"), Ok(true));
        assert!(cache.enabled(&defaults, "one", "a", "search").is_err());
    }

    #[test]
    fn two_workers_publish_only_whole_snapshots() {
        let defaults = Defaults::from([("search".into(), 0)]);
        let first = Cache::default();
        let second = Cache::default();
        let check = |cache: &Cache, tenant: &str, user: &str| cache.enabled(&defaults, tenant, user, "search");
        assert!(first.age().is_err());
        for worker in [&first, &second] {
            worker.publish(&defaults, Instant::now(), 0, vec![]).expect("empty snapshot");
        }
        for worker in [&first, &second] {
            let rows = vec![row("one", "", 100), row("one", "a", 0), row("two", "a", 100)];
            worker.publish(&defaults, Instant::now(), 1, rows).expect("snapshot");
            assert_eq!(check(worker, "one", "b"), Ok(true));
            assert_eq!(check(worker, "one", "a"), Ok(false));
            assert_eq!(check(worker, "two", "a"), Ok(true));
            assert_eq!(check(worker, "two", "b"), Ok(false));
            assert!(check(worker, "", "a").is_err());
            let before = worker.0.load_full().expect("old snapshot");
            let rows = vec![row("one", "", 0), row("one", "a", 101)];
            assert!(worker.publish(&defaults, Instant::now(), 2, rows).is_err());
            assert!(Arc::ptr_eq(&before, &worker.0.load_full().expect("still current")));
            assert_eq!(check(worker, "one", "b"), Ok(true));
        }
    }
}
