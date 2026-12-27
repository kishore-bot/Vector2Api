//! The used DPoP proofs of one machine, shared by the workers of one supervisor,
//! as the rate counters are. The first shard also holds a random key that all
//! workers make their nonces with.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::fd::RawFd;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustix::fs::{MemfdFlags, memfd_create};
use v2_dpop::{BUCKET, Class, NonceKey, REPLAY_SHARDS, Replay, ReplayStore, SHARD_BYTES, SLOT, Seen, bucket_of, take};

const KEY_AT: u64 = SHARD_BYTES as u64;
const FILE_BYTES: u64 = KEY_AT + 32;
const LOCK_WAIT: Duration = Duration::from_millis(10);
const LOCK_POLL: Duration = Duration::from_micros(25);

/// Creates the empty shards. Pages that nobody wrote take no memory.
pub fn create() -> io::Result<Vec<File>> {
    let key = NonceKey::random().ok_or_else(|| io::Error::other("no random numbers"))?;
    (0..REPLAY_SHARDS)
        .map(|_| {
            let file = File::from(memfd_create("vector2-dpop-replay", MemfdFlags::CLOEXEC)?);
            file.set_len(FILE_BYTES)?;
            file.write_all_at(&key, KEY_AT)?;
            Ok(file)
        })
        .collect()
}

/// Reopens the inherited shards for one worker. Gives the store and the key.
pub fn open(fds: &[RawFd]) -> io::Result<(Replay, [u8; 32])> {
    let wrong = |why| io::Error::new(io::ErrorKind::InvalidInput, why);
    if fds.len() != REPLAY_SHARDS {
        return Err(wrong("wrong number of replay shards"));
    }
    let shards = fds
        .iter()
        .map(|fd| {
            // A file description of its own, so that flock() tells workers apart.
            let file = OpenOptions::new().read(true).write(true).open(format!("/proc/self/fd/{fd}"))?;
            if file.metadata()?.len() != FILE_BYTES {
                return Err(wrong("wrong size for a replay shard"));
            }
            Ok(Mutex::new(file))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let mut key = [0; 32];
    shards[0].lock().map_err(|_| wrong("replay shard"))?.read_exact_at(&mut key, KEY_AT)?;
    Ok((Arc::new(SharedReplay(shards)), key))
}

struct SharedReplay(Vec<Mutex<File>>);

impl ReplayStore for SharedReplay {
    fn once(&self, class: Class, hash: &[u8; 32], until: i64, now: i64) -> Result<(), Seen> {
        let (shard, start) = bucket_of(class, hash);
        // Every failure refuses the request.
        let file = self.0[shard].lock().map_err(|_| Seen::Full)?;
        let first = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if first.elapsed() < LOCK_WAIT => std::thread::sleep(LOCK_POLL),
                Err(_) => return Err(Seen::Full),
            }
        }
        let result = write_once(&file, start as u64, hash, until, now);
        file.unlock().map_err(|_| Seen::Full)?;
        result
    }
}

fn write_once(file: &File, start: u64, hash: &[u8; 32], until: i64, now: i64) -> Result<(), Seen> {
    let mut bucket = [0; BUCKET * SLOT];
    file.read_exact_at(&mut bucket, start).map_err(|_| Seen::Full)?;
    let at = take(&mut bucket, hash, until, now)?;
    file.write_all_at(&bucket[at..at + SLOT], start + at as u64).map_err(|_| Seen::Full)
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd;

    use super::*;

    #[test]
    #[ignore = "a measurement, not a check"]
    fn time_of_one_shared_entry() {
        let files = create().unwrap();
        let fds: Vec<RawFd> = files.iter().map(AsRawFd::as_raw_fd).collect();
        let (store, _) = open(&fds).unwrap();
        const PROOFS: u32 = 20_000;
        let start = Instant::now();
        for n in 0..PROOFS {
            let mut hash = [0; 32];
            hash[14..18].copy_from_slice(&n.to_le_bytes());
            hash[16..20].copy_from_slice(&n.to_le_bytes());
            store.once(Class::Caller, &hash, 160, 100).unwrap();
        }
        println!("one entry in the shared replay store: {:?}", start.elapsed() / PROOFS);
    }

    #[test]
    fn two_workers_take_one_proof_once_and_share_the_nonce_key() {
        let files = create().unwrap();
        let fds: Vec<RawFd> = files.iter().map(AsRawFd::as_raw_fd).collect();
        let (first, key_one) = open(&fds).unwrap();
        let (second, key_two) = open(&fds).unwrap();
        assert_eq!(key_one, key_two);
        assert_ne!(key_one, [0; 32]);
        let nonce = NonceKey::from_secret(&key_one).make(100);
        assert_eq!(NonceKey::from_secret(&key_two).read(&nonce, 100), Some(100));
        for n in 0..200_u8 {
            let hash = [n; 32];
            first.once(Class::Caller, &hash, 160, 100).unwrap();
            assert_eq!(second.once(Class::Caller, &hash, 160, 100), Err(Seen::Before));
            assert_eq!(first.once(Class::Caller, &hash, 160, 100), Err(Seen::Before));
        }
        second.once(Class::Caller, &[1; 32], 260, 160).unwrap();
    }
}
