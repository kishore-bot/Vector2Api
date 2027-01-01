//! Where runs and spend are kept: the database, or the memory of one worker.
//! Every change of a run is one conditional step, so a yes counts once and a
//! stopped run stays stopped.

pub(crate) mod db;
pub(crate) mod mem;
pub(crate) mod tables;

use v2_sdk::Error;

use crate::memo::Run;
use crate::memory::book::Notes;

/// Why a run goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Claim {
    /// A yes that has not ended.
    Yes,
    No,
    /// A yes or a question that ended: it is asked again.
    Late,
    /// Running, and the lease of its worker ended.
    Dead,
}

/// Who a day counts for, and its limits.
pub(crate) struct Allowance<'a> {
    pub(crate) who: &'a str,
    pub(crate) tokens: i64,
    pub(crate) calls: i64,
}

pub(crate) trait Book: Notes {
    /// Stores a new running run and gives its id.
    async fn create(&self, tenant: &str, run: &Run, token: &str, lease: i64) -> Result<String, Error>;
    async fn get(&self, tenant: &str, id: &str) -> Result<Option<Run>, Error>;
    /// Stores `run`, only while it is running under `token`. False: it was stopped
    /// or another worker has it, so nothing more may be done for it.
    async fn save(&self, tenant: &str, run: &Run, token: &str, lease: i64) -> Result<bool, Error>;
    /// Takes a run over, only if it is in the state of `claim`.
    async fn claim(&self, tenant: &str, run: &Run, claim: Claim, token: &str, lease: i64) -> Result<bool, Error>;
    /// Records a yes or no, only for a waiting run and the digest it waits for.
    async fn decide(&self, tenant: &str, id: &str, digest: &str, yes: bool, seconds: i64) -> Result<bool, Error>;
    async fn stop(&self, tenant: &str, id: &str, user: &str) -> Result<bool, Error>;
    /// The waiting runs of `user`, or of the whole tenant.
    async fn waiting(&self, tenant: &str, user: Option<&str>) -> Result<Vec<Run>, Error>;
    /// Every run of `user` that has not ended, the newest first.
    async fn unfinished(&self, tenant: &str, user: &str) -> Result<Vec<Run>, Error>;
    /// Removes a run of `user` that has ended.
    async fn remove(&self, tenant: &str, id: &str, user: &str) -> Result<bool, Error>;
    /// Removes a block of runs of all tenants that did not change for `keep`
    /// seconds and have no living lease, and of spend before `before_day`. Gives
    /// the size of the larger block found, never a row.
    async fn clean(&self, keep: i64, before_day: i64, most: i64) -> Result<i64, Error>;
    /// Adds one call and `tokens` to the day, only if both stay in the limits.
    async fn reserve(&self, tenant: &str, day: i64, allow: &Allowance<'_>, tokens: i64) -> Result<bool, Error>;
    /// Corrects a reservation by `change` tokens.
    async fn settle(&self, tenant: &str, day: i64, who: &str, change: i64) -> Result<(), Error>;
    /// Gives back a reservation of `tokens` for which no model was asked: the
    /// tokens and the call.
    async fn release(&self, tenant: &str, day: i64, who: &str, tokens: i64) -> Result<(), Error>;
    /// Forgets a run that ended. Only the memory does.
    fn forget(&self, _tenant: &str, _id: &str) {}
}
