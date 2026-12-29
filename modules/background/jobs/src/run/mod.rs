//! Running jobs: the places of this process, the leases and the regular work.

pub(crate) mod judge;
pub(crate) mod one;
pub(crate) mod port;
pub(crate) mod queue;
pub(crate) mod runner;
pub(crate) mod schedules;
pub(crate) mod tick;

use std::sync::Arc;
use std::time::Duration;

use v2_sdk::AsyncHost;

use crate::core::Core;
use crate::registry::Registry;
use crate::run::judge::Rules;
use crate::run::runner::Runner;

/// Runs the jobs of this process, with `core.places` places. At a stop of the app
/// it takes no new job, and returns when the running ones have stored their end.
pub(crate) async fn serve(core: Arc<Core>, jobs: Arc<Registry>, host: AsyncHost) {
    for job in jobs.jobs() {
        if job.deadline > core.settings.lease {
            core.warn(&format!(
                "jobs: the deadline of {} is over [jobs] lease. On SQLite a job that holds the writer \
                 blocks its own renewal; raise lease there.",
                job.name
            ));
        }
    }
    let runner = Runner {
        port: Arc::clone(&core),
        jobs: Arc::clone(&jobs),
        rules: Rules::of(&core.settings),
        places: Arc::clone(&core.places),
    };
    let longest = Duration::from_millis(core.settings.poll_ms);
    let wake = Arc::clone(&core);
    let taken = runner.run(&wake.wake, longest, host.stopping());
    tokio::join!(taken, tick::tick(core, jobs, host.stopping()));
}
