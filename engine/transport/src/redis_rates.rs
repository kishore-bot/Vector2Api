//! Rate counters that all machines share (`[limits] rates = "redis"`).
//!
//! A worker does not ask for every request: it reserves a part of the
//! allowance, a twentieth, and counts that down by itself. What is reserved is
//! counted on the server, so all workers together never pass the limit. A part
//! that one worker does not use is lost to the others until the window ends.
//! A refusal is remembered until then.
//!
//! While one question for a key is under way, others for it reserve only
//! their own request, so requests that arrive together hold nothing.
//!
//! When the server cannot say, the counters of this machine decide.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use v2_security::{RateCheck, RateKey, RateRefusal, RateStore, RouteRate};
use v2_valkey::redis::cmd;
use v2_valkey::Link;

/// A part is this share of the allowance, at least one.
const PARTS: u32 = 20;
/// The most keys that one worker remembers.
const KEYS: usize = 16_384;

/// Reserves up to ARGV[3] of the ARGV[1] requests of a window of ARGV[2]
/// milliseconds, which starts with the first one. Gives what was reserved and
/// what is left of the window.
const RESERVE: &str = "local used=tonumber(redis.call('GET',KEYS[1]) or '0') \
    local left=redis.call('PTTL',KEYS[1]) \
    if left<=0 then used=0 left=tonumber(ARGV[2]) end \
    local give=math.min(tonumber(ARGV[3]),tonumber(ARGV[1])-used) \
    if give<=0 then return {0,left} end \
    redis.call('SET',KEYS[1],used+give,'PX',left) \
    return {give,left}";

static SHARED: AtomicBool = AtomicBool::new(false);
static FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// How often this worker counted on its machine because the server could not
/// say, for `pulse`. None when its rates are not shared.
#[must_use]
pub fn fallbacks() -> Option<u64> {
    SHARED.load(Ordering::Relaxed).then(|| FALLBACKS.load(Ordering::Relaxed))
}

/// What this worker holds of one key.
#[derive(Clone, Copy)]
struct Part {
    left: u32,
    /// When its window ends on the server, counted from before the question.
    ends: Instant,
    /// The server has nothing more in this window.
    spent: bool,
}

struct Inner {
    link: Link,
    prefix: String,
    /// The counters of this machine, for when the server cannot say.
    machine: Arc<dyn RateStore>,
    parts: Mutex<HashMap<RateKey, Part>>,
    /// The keys that a question for a whole part is under way for.
    asking: Mutex<HashSet<RateKey>>,
}

/// One question. The first for a key asks for a part; dropped, also by a
/// request that goes away, it makes room for the next one.
struct Question {
    inner: Arc<Inner>,
    key: RateKey,
    first: bool,
}

impl Question {
    fn new(inner: Arc<Inner>, key: RateKey) -> Self {
        let first = inner.asking().insert(key);
        Self { inner, key, first }
    }
}

impl Drop for Question {
    fn drop(&mut self) {
        if self.first {
            self.inner.asking().remove(&self.key);
        }
    }
}

pub struct RedisRates(Arc<Inner>);

impl Inner {
    fn parts(&self) -> MutexGuard<'_, HashMap<RateKey, Part>> {
        self.parts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn asking(&self) -> MutexGuard<'_, HashSet<RateKey>> {
        self.asking.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the part says without the server; None: ask.
    fn known(&self, key: &RateKey, now: Instant) -> Option<Result<(), RateRefusal>> {
        let mut parts = self.parts();
        let part = parts.get_mut(key).filter(|part| now < part.ends)?;
        if part.left > 0 {
            part.left -= 1;
            return Some(Ok(()));
        }
        part.spent.then(|| Err(RateRefusal::Wait(part.ends - now)))
    }

    /// Keeps what the server gave, less the request that asked.
    fn keep(&self, key: RateKey, give: u32, ends: Instant) {
        let mut parts = self.parts();
        if parts.len() >= KEYS && !parts.contains_key(&key) {
            let now = Instant::now();
            parts.retain(|_, part| now < part.ends);
            // Without room the key is asked for each time.
            if parts.len() >= KEYS {
                return;
            }
        }
        let part = parts.entry(key).or_insert(Part { left: 0, ends, spent: false });
        // A part of an ended window is worth nothing in the new one. Answers of
        // one window end within a short time of each other.
        if ends > part.ends + Duration::from_millis(500) {
            *part = Part { left: 0, ends, spent: false };
        }
        part.ends = part.ends.min(ends);
        part.spent = give == 0;
        part.left = part.left.saturating_add(give.saturating_sub(1));
    }

    async fn reserve(self: Arc<Self>, question: Question, rate: RouteRate) -> Result<(), RateRefusal> {
        let (key, limit) = (question.key, rate.requests.get());
        let mut name = format!("{}:rate:", self.prefix);
        for byte in key {
            use std::fmt::Write;
            let _ = write!(name, "{byte:02x}");
        }
        // Another limit of the same route counts on its own: it is part of the key.
        let mut reserve = cmd("EVAL");
        reserve.arg(RESERVE).arg(1).arg(name).arg(limit).arg(u64::from(rate.seconds.get()) * 1000);
        reserve.arg(if question.first { (limit / PARTS).max(1) } else { 1 });
        let asked = Instant::now();
        let Some((give, left)) = self.link.run::<(u32, u64)>(&reserve).await else {
            FALLBACKS.fetch_add(1, Ordering::Relaxed);
            return self.machine.take(key, rate);
        };
        let ends = asked + Duration::from_millis(left);
        self.keep(key, give, ends);
        match give {
            0 => Err(RateRefusal::Wait(ends.saturating_duration_since(Instant::now()))),
            _ => Ok(()),
        }
    }
}

impl RedisRates {
    #[must_use]
    pub fn new(link: Link, prefix: String, machine: Arc<dyn RateStore>) -> Self {
        SHARED.store(true, Ordering::Relaxed);
        Self(Arc::new(Inner { link, prefix, machine, parts: Mutex::default(), asking: Mutex::default() }))
    }
}

impl RateStore for RedisRates {
    /// Only for a caller that cannot wait: this machine counts.
    fn take(&self, key: RateKey, rate: RouteRate) -> Result<(), RateRefusal> {
        self.0.machine.take(key, rate)
    }

    fn ask(&self, key: RateKey, rate: RouteRate) -> Result<Option<RateCheck>, RateRefusal> {
        match self.0.known(&key, Instant::now()) {
            Some(said) => said.map(|()| None),
            None => {
                let question = Question::new(Arc::clone(&self.0), key);
                Ok(Some(Box::pin(Arc::clone(&self.0).reserve(question, rate))))
            }
        }
    }
}

#[cfg(test)]
mod tests;
