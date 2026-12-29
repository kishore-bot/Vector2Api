//! Takes deliveries for the free places of each listener and runs them. Every
//! listener has its own places, so a slow one does not hold up another.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::task::{Id, JoinError, JoinSet};
use tokio::time::sleep;
use v2_sdk::{AsyncHost, Error};

use crate::core::Core;
use crate::ids;
use crate::registry::{Listener, Registry};
use crate::run::end::claim;
use crate::run::one::one;
use crate::store::{ID, LOOK};

const SHORTEST: Duration = Duration::from_millis(20);

/// The tries that run now, and the listener of each.
#[derive(Default)]
struct Running {
    tasks: JoinSet<()>,
    of: HashMap<Id, usize>,
}

impl Running {
    /// The places of a listener that are taken.
    fn busy(&self, at: usize) -> usize {
        self.of.values().filter(|one| **one == at).count()
    }

    fn start(&mut self, at: usize, work: impl Future<Output = ()> + 'static) {
        let task = self.tasks.spawn_local(work);
        self.of.insert(task.id(), at);
    }

    /// A try that panicked gives its place back too.
    fn ended(&mut self, joined: Result<(Id, ()), JoinError>) {
        let id = match joined {
            Ok((id, ())) => id,
            Err(error) => error.id(),
        };
        self.of.remove(&id);
    }
}

/// Claims up to `free` deliveries of one listener and starts them. Gives how
/// many it started before an error too, through `running`.
async fn fill(
    core: &Arc<Core>,
    at: usize,
    listener: &Listener,
    free: usize,
    running: &mut Running,
) -> Result<usize, Error> {
    let names: Vec<String> = std::iter::once(&listener.name).chain(&listener.aliases).cloned().collect();
    let rows = core.run(LOOK, &[names.into(), (free as i64).into()]).await?.rows()?;
    let mut started = 0;
    for row in rows {
        let token = ids::token()?;
        if let Some(row) = claim(core, &row.get::<String>(ID)?, &token).await? {
            running.start(at, one(Arc::clone(core), listener.clone(), row, token));
            started += 1;
        }
    }
    Ok(started)
}

/// Runs until the app stops, and then until the running tries have stored their
/// end.
pub(crate) async fn run(core: Arc<Core>, registry: Arc<Registry>, host: AsyncHost) {
    let listeners = registry.listeners();
    let longest = Duration::from_millis(core.settings.poll_ms);
    let stop = host.stopping();
    tokio::pin!(stop);
    let mut stopped = false;
    let mut running = Running::default();
    let mut wait = SHORTEST;
    // The listener that is looked at first, so none is last every time.
    let mut first = 0;
    loop {
        while let Some(joined) = running.tasks.try_join_next_with_id() {
            running.ended(joined);
        }
        if stopped && running.tasks.is_empty() {
            return;
        }
        for step in 0..listeners.len() {
            if stopped {
                break;
            }
            let at = (first + step) % listeners.len();
            let own = listeners[at].concurrency.saturating_sub(running.busy(at));
            let free = own.min(core.settings.workers.saturating_sub(running.tasks.len()));
            if free == 0 {
                continue;
            }
            match fill(&core, at, &listeners[at], free, &mut running).await {
                Ok(0) => {}
                Ok(_) => wait = SHORTEST,
                Err(error) => {
                    let message = format!("events: the queue could not be read ({})", error.code());
                    core.warn_rarely("read", &message);
                }
            }
        }
        first = (first + 1) % listeners.len().max(1);
        tokio::select! {
            biased;
            () = &mut stop, if !stopped => stopped = true,
            Some(joined) = running.tasks.join_next_with_id(), if !running.tasks.is_empty() => {
                running.ended(joined);
                wait = SHORTEST;
            }
            () = core.ready.notified(), if !stopped => wait = SHORTEST,
            () = sleep(wait), if !stopped => wait = (wait * 2).min(longest),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Running;

    #[tokio::test]
    async fn every_end_frees_its_place_also_a_panic() {
        let local = tokio::task::LocalSet::new();
        local
            .run_until(async {
                let mut running = Running::default();
                running.start(0, async {});
                running.start(1, async { panic!("a fault") });
                assert_eq!((running.busy(0), running.busy(1)), (1, 1));
                while let Some(joined) = running.tasks.join_next_with_id().await {
                    running.ended(joined);
                }
                assert_eq!((running.busy(0), running.busy(1)), (0, 0));
            })
            .await;
    }
}
