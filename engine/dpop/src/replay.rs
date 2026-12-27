//! Proofs that were used, until they are refused by their age anyway.
//!
//! A table of fixed size: shards of buckets of [`BUCKET`] slots. A slot holds 16
//! bytes of the hash of a proof and the second it ends. A full bucket refuses the
//! request: a live proof is never dropped, so memory has a limit and a flood can
//! never make an old proof count again.

use std::sync::Mutex;

/// Bytes of one slot: 16 of the hash, 8 of the end.
pub const SLOT: usize = 24;
/// Slots that one proof can use.
pub const BUCKET: usize = 32;
/// Independently locked parts.
pub const REPLAY_SHARDS: usize = 16;

/// Who sent the proof. Each has its own room, so proofs that anybody can make
/// (to ask for tokens) never fill the room of signed-in callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// A request that asks for tokens.
    Asking,
    /// A request with a bound access token that was verified.
    Caller,
}

impl Class {
    /// Buckets of one shard, for this class.
    #[must_use]
    pub const fn buckets(self) -> usize {
        match self {
            Self::Asking => 256,
            Self::Caller => 3840,
        }
    }

    const fn first(self) -> usize {
        match self {
            Self::Caller => 0,
            Self::Asking => Self::Caller.buckets(),
        }
    }
}

/// Bytes of one shard.
pub const SHARD_BYTES: usize = (Class::Caller.buckets() + Class::Asking.buckets()) * BUCKET * SLOT;

/// Why a proof is not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// It was used before.
    Before,
    /// It cannot be remembered now, so it is not taken.
    Full,
}

pub trait ReplayStore: Send + Sync {
    /// Takes a proof for the first time.
    ///
    /// # Errors
    /// It was taken before, or there is no room to remember it.
    fn once(&self, class: Class, hash: &[u8; 32], until: i64, now: i64) -> Result<(), Seen>;
}

/// The shard of a proof, and where its bucket starts in the shard.
#[must_use]
pub fn bucket_of(class: Class, hash: &[u8; 32]) -> (usize, usize) {
    let shard = usize::from(hash[16]) % REPLAY_SHARDS;
    let spread = usize::from(u16::from_le_bytes([hash[17], hash[18]]));
    let bucket = class.first() + spread % class.buckets();
    (shard, bucket * BUCKET * SLOT)
}

/// Takes the proof into its bucket of `BUCKET * SLOT` bytes. Gives where the
/// changed slot starts, so that only that one is written back.
///
/// # Errors
/// As [`ReplayStore::once`].
pub fn take(bucket: &mut [u8], hash: &[u8; 32], until: i64, now: i64) -> Result<usize, Seen> {
    let mut free = None;
    for (at, slot) in bucket.as_chunks::<SLOT>().0.iter().enumerate() {
        let ends = slot[16..].try_into().map_or(0, i64::from_le_bytes);
        if ends <= now {
            free.get_or_insert(at * SLOT);
        } else if slot[..16] == hash[..16] {
            return Err(Seen::Before);
        }
    }
    let at = free.ok_or(Seen::Full)?;
    bucket[at..at + 16].copy_from_slice(&hash[..16]);
    bucket[at + 16..at + SLOT].copy_from_slice(&until.to_le_bytes());
    Ok(at)
}

/// The table of one process.
pub struct LocalReplay(Vec<Mutex<Vec<u8>>>);

impl Default for LocalReplay {
    fn default() -> Self {
        Self((0..REPLAY_SHARDS).map(|_| Mutex::new(vec![0; SHARD_BYTES])).collect())
    }
}

/// The name that other crates read.
pub type Replay = std::sync::Arc<dyn ReplayStore>;

impl ReplayStore for LocalReplay {
    fn once(&self, class: Class, hash: &[u8; 32], until: i64, now: i64) -> Result<(), Seen> {
        let (shard, start) = bucket_of(class, hash);
        let mut shard = self.0[shard].lock().map_err(|_| Seen::Full)?;
        take(&mut shard[start..start + BUCKET * SLOT], hash, until, now).map(drop)
    }
}
