//! Tokens that were verified, kept for a short time, so a signature is not checked
//! on every request. The key is the SHA-256 of the token, never the token. Only a
//! verified identity is kept, so wrong tokens cannot push good ones out.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ring::digest::{SHA256, digest};

use crate::identity::Identity;

/// The longest a verified token is kept, so a key that was taken back stops soon.
pub const KEEP: Duration = Duration::from_secs(5);

/// Parts with a lock of their own, so many threads do not wait for one.
const SHARDS: usize = 16;
/// Tokens of one part. 8192 in all, for each worker.
const PER_SHARD: usize = 512;

pub type TokenKey = [u8; 32];

pub fn token_key(token: &[u8]) -> TokenKey {
    let mut key = [0; 32];
    key.copy_from_slice(digest(&SHA256, token).as_ref());
    key
}

struct Entry {
    identity: Arc<Identity>,
    until: Instant,
}

#[derive(Default)]
pub struct TokenCache {
    shards: [Mutex<HashMap<TokenKey, Entry>>; SHARDS],
}

impl TokenCache {
    fn shard(&self, key: &TokenKey) -> MutexGuard<'_, HashMap<TokenKey, Entry>> {
        let shard = &self.shards[usize::from(key[0]) % SHARDS];
        shard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self, key: &TokenKey, now: Instant) -> Option<Arc<Identity>> {
        let shard = self.shard(key);
        let entry = shard.get(key)?;
        (entry.until > now).then(|| entry.identity.clone())
    }

    /// Keeps `identity` for `left`, which is how long the token still works, but
    /// never longer than `KEEP`.
    pub fn put(&self, key: TokenKey, identity: Arc<Identity>, left: Duration, now: Instant) {
        let until = now + left.min(KEEP);
        if until <= now {
            return;
        }
        let mut shard = self.shard(&key);
        if shard.len() >= PER_SHARD && !shard.contains_key(&key) {
            shard.retain(|_, entry| entry.until > now);
            if shard.len() >= PER_SHARD
                && let Some(&one) = shard.keys().next()
            {
                shard.remove(&one);
            }
        }
        shard.insert(key, Entry { identity, until });
    }

    /// How many tokens are kept.
    pub fn len(&self) -> usize {
        let shards = self.shards.iter();
        shards
            .map(|shard| shard.lock().unwrap_or_else(PoisonError::into_inner).len())
            .sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one() -> Arc<Identity> {
        Arc::new(Identity::new("t".into(), "u".into(), Vec::new(), None))
    }

    #[test]
    fn a_token_is_kept_for_the_shorter_of_its_end_and_five_seconds() {
        let (cache, now) = (TokenCache::default(), Instant::now());
        let (short, long) = (token_key(b"a"), token_key(b"b"));
        cache.put(short, one(), Duration::from_secs(1), now);
        cache.put(long, one(), Duration::from_secs(3600), now);
        assert!(cache.get(&short, now).is_some());
        assert!(cache.get(&short, now + Duration::from_secs(1)).is_none());
        assert!(cache.get(&long, now + KEEP - Duration::from_millis(1)).is_some());
        assert!(cache.get(&long, now + KEEP).is_none());
        cache.put(token_key(b"c"), one(), Duration::ZERO, now);
        assert!(cache.get(&token_key(b"c"), now).is_none());
    }

    #[test]
    fn the_cache_is_bounded() {
        let (cache, now) = (TokenCache::default(), Instant::now());
        for n in 0..(SHARDS * PER_SHARD * 2) {
            cache.put(token_key(&n.to_be_bytes()), one(), KEEP, now);
        }
        assert!(cache.len() <= SHARDS * PER_SHARD);
        // A new token still gets in when its part is full.
        let new = token_key(b"new");
        cache.put(new, one(), KEEP, now);
        assert!(cache.get(&new, now).is_some());
    }
}
