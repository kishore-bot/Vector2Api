//! Bounded Linux caller quotas shared by workers of one supervisor.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::fd::RawFd;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustix::fs::{MemfdFlags, memfd_create};
use rustix::time::{ClockId, clock_gettime};
use v2_core::route_limits::{
    RATE_SHARDS, RATE_SLOTS, RateKey, RateRefusal, RateSlot, RateStore, RouteRate, rate_shard,
    rate_update,
};

const SLOT_STRIDE: u64 = 64;
const SHARD_SIZE: u64 = SLOT_STRIDE * RATE_SLOTS as u64;
const LOCK_WAIT: Duration = Duration::from_millis(10);
const LOCK_POLL: Duration = Duration::from_micros(25);

/// Creates zero-filled anonymous shards. The supervisor keeps these across worker restarts.
pub fn create() -> io::Result<Vec<File>> {
    (0..RATE_SHARDS)
        .map(|_| {
            let file = File::from(memfd_create("vector2-route-rate", MemfdFlags::CLOEXEC)?);
            file.set_len(SHARD_SIZE)?;
            Ok(file)
        })
        .collect()
}

/// Reopens each inherited Linux descriptor with a worker-specific file description.
pub fn open(fds: &[RawFd]) -> io::Result<Arc<dyn RateStore>> {
    if fds.len() != RATE_SHARDS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "wrong number of rate shards",
        ));
    }
    let shards = fds
        .iter()
        .map(|fd| {
            // dup() would keep the same file description. flock() must distinguish workers.
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(format!("/proc/self/fd/{fd}"))?;
            if file.metadata()?.len() != SHARD_SIZE {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "wrong size for rate shard",
                ));
            }
            Ok(Mutex::new(file))
        })
        .collect::<io::Result<Vec<_>>>()?;
    Ok(Arc::new(SharedRates(shards)))
}

struct SharedRates(Vec<Mutex<File>>);

impl RateStore for SharedRates {
    fn take(&self, key: RateKey, rate: RouteRate) -> Result<(), RateRefusal> {
        // A worker's transports can use the same file handle on different threads.
        let file = self.0[rate_shard(&key)]
            .lock()
            .map_err(|_| RateRefusal::Busy)?;
        let first = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if first.elapsed() < LOCK_WAIT => {
                    std::thread::sleep(LOCK_POLL)
                }
                Err(_) => return Err(RateRefusal::Busy),
            }
        }
        let now = clock_gettime(ClockId::Monotonic);
        let now = (now.tv_sec as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(now.tv_nsec as u64);
        let result = rate_update(key, rate, now, |at| read(&file, at))
            .and_then(|(at, slot)| write(&file, at, slot));
        file.unlock().map_err(|_| RateRefusal::Busy)?;
        result
    }
}

fn read(file: &File, at: usize) -> Result<RateSlot, RateRefusal> {
    let mut bytes = [0; 44];
    file.read_exact_at(&mut bytes, at as u64 * SLOT_STRIDE)
        .map_err(|_| RateRefusal::Busy)?;
    Ok(RateSlot {
        key: bytes[..32].try_into().expect("slot key"),
        expires_ns: u64::from_le_bytes(bytes[32..40].try_into().expect("slot expiry")),
        used: u32::from_le_bytes(bytes[40..].try_into().expect("slot count")),
    })
}

fn write(file: &File, at: usize, slot: RateSlot) -> Result<(), RateRefusal> {
    let mut bytes = [0; 44];
    bytes[..32].copy_from_slice(&slot.key);
    bytes[32..40].copy_from_slice(&slot.expires_ns.to_le_bytes());
    bytes[40..].copy_from_slice(&slot.used.to_le_bytes());
    file.write_all_at(&bytes, at as u64 * SLOT_STRIDE)
        .map_err(|_| RateRefusal::Busy)
}
