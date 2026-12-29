//! The limits and the time of the store. Written only; run later.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Found, Lead};
use crate::cache::{Cache, MOST_ONE};
use crate::reply::Out;

fn cache(budget: usize) -> Arc<Cache> {
    Cache::new(budget, Duration::from_secs(1))
}

fn key(name: &str) -> Arc<[u8]> {
    name.as_bytes().into()
}

fn keep(cache: &Arc<Cache>, name: &str, tenant: Option<&str>, bytes: usize, until: Instant) {
    let lead = Lead::alone(cache, key(name), 0);
    lead.answered(&Out::Json(vec![b'x'; bytes]), tenant.map(|t| t.as_bytes().to_vec()), until, Some(0));
}

fn has(cache: &Arc<Cache>, name: &str, now: Instant) -> bool {
    matches!(cache.find(&key(name), 0, now), Found::Kept(_))
}

#[test]
fn an_answer_ends_with_its_seconds() {
    let (cache, now) = (cache(1 << 20), Instant::now());
    keep(&cache, "a", None, 10, now + Duration::from_secs(5));
    assert!(has(&cache, "a", now + Duration::from_secs(4)));
    assert!(!has(&cache, "a", now + Duration::from_secs(5)));
}

#[test]
fn what_was_not_used_longest_goes_first() {
    let (cache, now) = (cache(2_000), Instant::now());
    let until = now + Duration::from_secs(60);
    keep(&cache, "a", None, 600, until);
    keep(&cache, "b", None, 600, until);
    assert!(has(&cache, "a", now));
    keep(&cache, "c", None, 600, until);
    assert!(has(&cache, "a", now) && has(&cache, "c", now) && !has(&cache, "b", now));
}

#[test]
fn one_tenant_takes_at_most_a_quarter_and_leaves_the_others() {
    let (cache, now) = (cache(8_000), Instant::now());
    let until = now + Duration::from_secs(60);
    keep(&cache, "other", Some("t2"), 500, until);
    for name in ["a", "b", "c", "d"] {
        keep(&cache, name, Some("t1"), 600, until);
    }
    assert!(has(&cache, "other", now) && has(&cache, "d", now) && !has(&cache, "a", now));
}

#[test]
fn an_answer_over_the_limit_is_not_kept() {
    let (cache, now) = (cache(64 << 20), Instant::now());
    keep(&cache, "big", None, MOST_ONE, now + Duration::from_secs(60));
    assert!(!has(&cache, "big", now));
}
