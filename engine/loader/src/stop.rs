//! The stop of an app, before the close: every module is told that it has begun,
//! and after the requests and the work of the app have ended, each one says when
//! its own work has ended. Services still answer all that time.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use v2_abi::level;

use crate::answer::into_result;
use crate::host::Core;
use crate::set::Set;
use crate::waiter::Completion;

/// The least time the modules get to end their work.
pub const STOP_LEAST: Duration = Duration::from_secs(2);

struct Left {
    core: Arc<Core>,
    ticket: u64,
    answer: Arc<Completion>,
}

/// The modules that have not said yet that they are done.
pub struct Stopped {
    left: Vec<Left>,
}

impl Stopped {
    /// Takes the answers that came. True when every module is done. Never waits.
    pub fn done(&mut self) -> bool {
        self.left.retain(|one| take(one, Duration::ZERO));
        self.left.is_empty()
    }

    /// Waits up to `limit` for all of them together. The ones that are late are
    /// named in the log.
    pub fn wait(mut self, limit: Duration) {
        let until = Instant::now() + limit;
        self.left.retain(|one| take(one, until.saturating_duration_since(Instant::now())));
        self.late();
    }

    /// Gives up: names the modules that are not done in the log.
    pub fn late(&mut self) {
        for one in self.left.drain(..) {
            one.core.abandon(one.ticket);
            one.core.log(
                level::WARN,
                "did not end its own work within the time of the stop. It is closed now. \
                 Raise [limits] drain when the work needs longer.",
            );
        }
    }
}

/// Whether the module is still waited for after `limit`.
fn take(one: &Left, limit: Duration) -> bool {
    let Some(answer) = one.answer.wait(Some(limit)) else {
        return true;
    };
    if let Err(error) = into_result(answer) {
        one.core.log(level::WARN, &format!("ended its work with {error}"));
    }
    false
}

impl Set {
    /// Tells every module, all at once, that the stop of the app has begun. Only
    /// the first call does anything. It does not wait.
    pub fn stopping(&self) {
        if !self.told.swap(true, Relaxed) {
            self.opened().iter().for_each(|instance| instance.stopping());
        }
    }

    /// Asks every module to say when its own work has ended. Call it when the
    /// requests and the work of the app are over. Only the first call asks; a
    /// later one gives nothing to wait for.
    pub fn stopped(&self) -> Stopped {
        self.stopping();
        if self.asked.swap(true, Relaxed) {
            return Stopped { left: Vec::new() };
        }
        let left = self.opened().iter().map(|instance| {
            let answer = Completion::new();
            let ticket = instance.ask_stopped(answer.clone());
            Left { core: instance.core.clone(), ticket, answer }
        });
        Stopped { left: left.collect() }
    }
}
