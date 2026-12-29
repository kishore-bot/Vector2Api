//! Cooperative stack samples from the runtime threads executing Vector code.

use std::backtrace::Backtrace;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub const MAX_DURATION: Duration = Duration::from_secs(60);
pub const INTERVAL: Duration = Duration::from_millis(20);
const MAX_SAMPLES: u32 = 1024;
const MAX_STACKS: usize = 128;
const MAX_FRAMES: usize = 16;
const MAX_SYMBOL_BYTES: usize = 160;
const CHECKPOINTS: usize = Checkpoint::KernelBoundary as usize + 1;

static SAMPLING: AtomicBool = AtomicBool::new(false);
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

struct Session {
    deadline: Instant,
    next: [Instant; CHECKPOINTS],
    attempts: u32,
    stacks: BTreeMap<Vec<String>, u32>,
}

/// Runtime locations where the current thread can collect its own stack.
#[derive(Clone, Copy)]
pub enum Checkpoint {
    Http3,
    MemoryQuery,
    Database,
    DatabasePage,
    KernelBoundary,
}

/// An invalid profiling window or a request to overlap a running session.
#[derive(Debug, PartialEq, Eq)]
pub enum StartError {
    Duration,
    Busy,
}

/// Enable stack collection for this process for at most 60 seconds.
///
/// # Errors
/// The duration must be positive and within the limit, and any previous session must be stopped.
pub fn start(duration: Duration) -> Result<(), StartError> {
    if duration.is_zero() || duration > MAX_DURATION {
        return Err(StartError::Duration);
    }
    let mut session = SESSION.lock().expect("stack sampler lock");
    if session.is_some() {
        return Err(StartError::Busy);
    }
    let now = Instant::now();
    *session = Some(Session {
        deadline: now + duration,
        next: [now; CHECKPOINTS],
        attempts: 0,
        stacks: BTreeMap::new(),
    });
    SAMPLING.store(true, Relaxed);
    Ok(())
}

/// Stop collection and return stack counts with caller frames first.
pub fn stop() -> Vec<(Vec<String>, u32)> {
    let mut session = SESSION.lock().expect("stack sampler lock");
    SAMPLING.store(false, Relaxed);
    session
        .take()
        .map_or_else(Vec::new, |session| session.stacks.into_iter().collect())
}

/// Check whether this process may collect a sample at its next checkpoint.
#[inline]
pub fn is_sampling() -> bool {
    SAMPLING.load(Relaxed)
}

/// Sample the current thread if this checkpoint is due. Workers skip busy collectors.
#[inline]
pub fn checkpoint(at: Checkpoint) {
    if is_sampling() {
        sample(at);
    }
}

#[cold]
#[inline(never)]
fn sample(at: Checkpoint) {
    let Ok(mut session) = SESSION.try_lock() else {
        return;
    };
    let Some(session) = session.as_mut() else {
        return;
    };
    let now = Instant::now();
    if now >= session.deadline || session.attempts >= MAX_SAMPLES {
        SAMPLING.store(false, Relaxed);
        return;
    }
    let next = &mut session.next[at as usize];
    if now < *next {
        return;
    }
    *next = now + INTERVAL;
    session.attempts += 1;
    let stack = stack_symbols(&Backtrace::force_capture().to_string());
    if stack.is_empty() {
        return;
    }
    let has_room = session.stacks.len() < MAX_STACKS;
    if let Some(count) = session.stacks.get_mut(&stack) {
        *count += 1;
    } else if has_room {
        session.stacks.insert(stack, 1);
    }
}

fn stack_symbols(backtrace: &str) -> Vec<String> {
    let mut frames = backtrace
        .lines()
        .filter_map(|line| {
            let (index, symbol) = line.trim().split_once(": ")?;
            index.parse::<usize>().ok()?;
            let path = symbol.strip_prefix('<').unwrap_or(symbol);
            let ours = path.starts_with("v2_") || path.starts_with("_native::");
            (ours
                && !path.starts_with("v2_core::profile::")
                && symbol.len() <= MAX_SYMBOL_BYTES
                && symbol.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || b" _:<>{}(),&*!+[]#.-".contains(&byte)
                }))
            .then(|| symbol.to_owned())
        })
        .take(MAX_FRAMES)
        .collect::<Vec<_>>();
    frames.reverse();
    frames
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_bounded_runtime_symbols_in_caller_order() {
        let trace = "   0: v2_core::profile::sample\n\
                     \x20  1: v2_db::page::Page::run::{{closure}}\n\
                     \x20           at /home/private/main.rs:12:3\n\
                     \x20  2: _native::page::operation::{{closure}}\n\
                     \x20  3: 0x1234\n\
                     \x20  4: v2_transport::/private/main.rs";
        assert_eq!(
            stack_symbols(trace),
            [
                "_native::page::operation::{{closure}}",
                "v2_db::page::Page::run::{{closure}}"
            ]
        );
        let many = " 0: v2_core::app::run\n".repeat(32);
        assert_eq!(stack_symbols(&many).len(), MAX_FRAMES);
    }
}
