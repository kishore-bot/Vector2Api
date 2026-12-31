//! Work that runs later, with retries and schedules: the module `jobs`.
//!
//! The app marks methods with `@job` of `vector2.jobs`; this module stores each
//! ask in its own tables (`v2-db-use`), takes the jobs for the free places of a
//! process, and has the engine run the method (`engine.work/1`).
//!
//! Batches (`batch`) and sagas (`saga`) live here too: the end of a job changes
//! them in one transaction (`follow`).
//!
//! What holds:
//! - a job that was stored stays until it is done, dead or removed by hand;
//!   finished rows are removed after `keep` and `keep_dead`;
//! - a job runs at least once, and may run twice after a crash, a lost lease or
//!   a database that was down when its end was stored: `job_id()` is the same;
//! - a try is not counted when nothing ran (no seat, the app stops). A run that
//!   was cancelled, or answered that a database is down, is free 20 times;
//! - one worker holds a lease at a time, ended or renewed only with its token, on
//!   the clock of the database;
//! - `concurrency` counts over all workers, as far as their leases are good: a
//!   worker that is cut off may still run while another takes its place;
//! - order is priority, then the fair turn of the tenants, then age. It is not a
//!   promise: retries, delays and several workers change what runs first, and a
//!   delayed job that becomes due may pass newer ones of its tenant;
//! - the input of a job is never logged and never listed. The text of an error
//!   that the app raises on purpose is stored, and `jobs dead` shows it;
//! - one runner for each process. `[jobs] workers = 0` runs nothing inside
//!   `vector2 run`, also no schedules and no clean-up: `vector2 jobs run` does.
//!
//! On SQLite one writer at a time: a job that writes for longer than `lease`
//! blocks its own renewal. On MySQL the takes go by the primary key or by the
//! unique key of the places, so they lock only what they change.

mod person;
mod add;
mod ask;
mod batch;
mod command;
mod core;
mod duration;
mod external;
mod follow;
mod ids;
mod registry;
mod run;
mod saga;
mod schedule;
mod settings;
mod start;
mod state;
mod store;
mod test;

use std::sync::Arc;

use v2_sdk::{Error, Host, Module, Service};

use crate::core::Core;
use crate::settings::JobSettings;

/// The tables and functions, for the tests of the module.
#[doc(hidden)]
pub fn schema() -> Result<(), v2_sdk::Error> {
    v2_db_use::Schema::new("jobs", &store::tables(), &store::functions()).map(drop)
}

pub struct Jobs;

impl Module for Jobs {
    type Settings = JobSettings;
    type Instance = Arc<Core>;

    const NAME: &'static str = "jobs";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Arc<Core>>] = &[
        Service::later("jobs.open/1", ask::open),
        Service::later("jobs.add/1", ask::later),
        Service::later("jobs.check/1", ask::check),
        Service::later("jobs.command/1", command::command),
        Service::later("jobs.load/1", start::load),
        Service::later("jobs.ready/1", start::ready),
        Service::later("jobs.put/1", external::put),
        Service::later("jobs.take/1", external::take),
        Service::later("jobs.renew/1", external::renew),
        Service::later("jobs.finish/1", external::finish),
        Service::later("jobs.batch/1", batch::ask::batch),
        Service::later("jobs.batch_progress/1", batch::ask::batch_progress),
        Service::later("jobs.batch_cancel/1", batch::ask::batch_cancel),
        Service::later("jobs.saga_start/1", saga::ask::saga_start),
        Service::later("jobs.person_export/1", person::export),
        Service::later("jobs.person_erase/1", person::erase_after_undos),
        Service::later("jobs.test_list/1", test::test_list),
        Service::later("jobs.test_run/1", test::test_run),
    ];

    fn open(settings: JobSettings, host: &Host) -> Result<Arc<Core>, Error> {
        Core::open(settings, host).map(Arc::new)
    }
}

v2_sdk::export_module!(Jobs);
