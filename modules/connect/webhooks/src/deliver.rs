//! One delivery job: load, check, sign, send and record.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use v2_db_use::Time;
use v2_sdk::Error;

use crate::net::{Lost, Net, Post};
use crate::repo::{Delivery, Endpoint, Failure, Repo};
use crate::seal::Sealer;
use crate::sign;

/// Seconds before each further try, about three days in all, as the specification
/// shows it. The first try is at once.
pub(crate) const PAUSES: [i64; 9] = [5, 300, 1800, 7200, 18000, 36000, 50400, 72000, 86400];
/// A delivery older than this ends, also when it only waited.
const MOST_AGE: i64 = 7 * 86400;
/// Seconds before a delivery to a busy endpoint is looked at again.
const BUSY_WAIT: i64 = 10;

/// The deliveries of this process that run now, for each endpoint.
#[derive(Default)]
pub(crate) struct Running(Mutex<HashMap<String, usize>>);

struct Place<'a>(&'a Running, String);

impl Running {
    fn map(&self) -> MutexGuard<'_, HashMap<String, usize>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn enter(&self, endpoint: &str, most: usize) -> Option<Place<'_>> {
        let mut map = self.map();
        let count = map.entry(endpoint.to_owned()).or_default();
        if *count >= most {
            return None;
        }
        *count += 1;
        Some(Place(self, endpoint.to_owned()))
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut map = self.0.map();
        if let Some(count) = map.get_mut(&self.1) {
            *count -= 1;
            if *count == 0 {
                map.remove(&self.1);
            }
        }
    }
}

pub(crate) struct Sending<'a, R, N> {
    pub(crate) repo: &'a R,
    pub(crate) net: &'a N,
    pub(crate) sealer: &'a Sealer,
    pub(crate) running: &'a Running,
    pub(crate) per_endpoint: usize,
}

/// What a sealed endpoint secret belongs to.
pub(crate) fn belongs(tenant: &str, id: &str) -> String {
    format!("endpoint\n{tenant}\n{id}")
}

impl<R: Repo, N: Net> Sending<'_, R, N> {
    fn keys(&self, tenant: &str, to: &Endpoint, now: Time) -> Result<Vec<Vec<u8>>, Error> {
        let bound = belongs(tenant, &to.id);
        let mut keys = vec![self.sealer.open(&to.secret, &bound)?];
        if let Some(old) = &to.old_secret
            && to.old_until.is_some_and(|until| until > now)
        {
            keys.push(self.sealer.open(old, &bound)?);
        }
        Ok(keys)
    }

    /// The try `tries` of a delivery. A job of an older try does nothing.
    pub(crate) async fn one(&self, tenant: &str, id: &str, tries: i64, now: Time) -> Result<(), Error> {
        let Some(delivery) = self.repo.delivery(tenant, id).await? else { return Ok(()) };
        if !delivery.waiting || delivery.tries != tries {
            return Ok(());
        }
        if now.0.saturating_sub(delivery.made.0) > MOST_AGE * 1_000_000 {
            return self.repo.dropped(tenant, &delivery, "not delivered within 7 days").await;
        }
        let endpoint = self.repo.endpoint(tenant, &delivery.endpoint).await?;
        let Some(endpoint) = endpoint.filter(|to| to.active) else {
            return self.repo.dropped(tenant, &delivery, "the endpoint was removed or switched off").await;
        };
        if let Some(until) = endpoint.paused_until.filter(|until| *until > now) {
            return self.repo.later(tenant, &delivery, (until.0 - now.0) / 1_000_000 + 1).await;
        }
        let Some(_place) = self.running.enter(&endpoint.id, self.per_endpoint) else {
            return self.repo.later(tenant, &delivery, BUSY_WAIT).await;
        };
        let Some(body) = self.repo.body(tenant, &delivery.event).await? else {
            return self.repo.dropped(tenant, &delivery, "the event was removed").await;
        };
        self.send(tenant, &delivery, &endpoint, &body, now).await
    }

    async fn send(&self, tenant: &str, delivery: &Delivery, to: &Endpoint, body: &str, now: Time) -> Result<(), Error> {
        let keys = self.keys(tenant, to, now)?;
        let bound = belongs(tenant, &to.id);
        if let Some(renewed) = self.sealer.renewed(&to.secret, to.old_secret.as_deref(), &bound) {
            // A fault leaves them as they were, and the next delivery tries again.
            let _ = self.repo.renew_endpoint(tenant, &to.id, renewed).await;
        }
        // The time of this try; the id stays the same over all tries.
        let timestamp = now.0 / 1_000_000;
        let signature = sign::header(&keys, &delivery.event, timestamp, body.as_bytes());
        let post = Post { url: &to.url, id: &delivery.event, timestamp, signature: &signature, body };
        let (status, why) = match self.net.post(post).await {
            Ok(status @ 200..300) => return self.repo.delivered(tenant, delivery, i64::from(status)).await,
            Ok(status @ 300..400) => (status, "a redirect, which is never followed"),
            Ok(status) => (status, "the endpoint answered with an error"),
            // Postponed: no try is used and no failure is counted.
            Err(Lost::Busy) => return self.repo.later(tenant, delivery, BUSY_WAIT).await,
            Err(Lost::Why(why)) => (0, why),
        };
        let off = status == 410;
        let next = usize::try_from(delivery.tries).ok().and_then(|at| PAUSES.get(at)).filter(|_| !off);
        let failure = Failure { status: i64::from(status), why: why.to_owned(), next: next.map(|s| spread(*s)), off };
        self.repo.failed(tenant, delivery, failure).await
    }
}

/// Up to a fifth more, so that many failed deliveries do not return together.
fn spread(seconds: i64) -> i64 {
    let random = sign::random::<1>().map_or(0, |[byte]| i64::from(byte));
    seconds + seconds * random / (5 * 255)
}
