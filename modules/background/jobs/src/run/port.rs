//! What the runner needs from the outside: the queue and the engine. A trait, so
//! that the tests of the runner need neither.

use v2_sdk::Error;

#[derive(Clone, Debug)]
pub(crate) struct Claimed {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) tenant: String,
    pub(crate) user: String,
    pub(crate) permissions: Vec<String>,
    pub(crate) limited: bool,
    pub(crate) input: Vec<u8>,
    /// How often the job was claimed, from 1, with the runs that cost no try.
    pub(crate) attempt: i64,
    /// Tries that the job has in all.
    pub(crate) tries: i64,
    /// Tries that may follow this one.
    pub(crate) left: i64,
}

pub(crate) enum Claim {
    Job(Box<Claimed>),
    /// Every place of this name is taken, by this or another worker.
    Full,
    /// Another worker was first.
    Gone,
}

/// How a try ended.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum End {
    Done,
    Dead { class: String, text: String },
    /// Waits `after` seconds. `back` gives the try back: it was not the job's fault.
    /// `unran`: nothing ran, so the claim is not counted at all.
    Again { after: i64, back: bool, unran: bool, error: Option<(String, String)> },
}

/// The arguments of `engine.work/1`, and the id of the job for `job_id()`.
#[derive(Clone, Debug)]
pub(crate) struct WorkCall {
    pub(crate) number: i64,
    pub(crate) tenant: Option<String>,
    pub(crate) user: Option<String>,
    pub(crate) permissions: Vec<String>,
    pub(crate) limited: bool,
    pub(crate) input: Vec<u8>,
    pub(crate) seconds: i64,
    pub(crate) id: String,
}

pub(crate) trait Port: Clone + 'static {
    /// `(id, name)` of jobs that may run, in the order they should.
    async fn look(&self, names: Vec<String>, many: i64) -> Result<Vec<(String, String)>, Error>;
    /// `slot` is the name of the job: it has `most` places over all workers.
    async fn claim(&self, id: &str, slot: &str, most: i64, token: &str, lease: i64) -> Result<Claim, Error>;
    /// False: the lease is lost.
    async fn renew(&self, id: &str, token: &str, lease: i64) -> Result<bool, Error>;
    /// False: the lease is lost, and nothing was written. `answer` is what a step
    /// of a saga returned.
    async fn end(&self, id: &str, token: &str, end: &End, answer: Option<&[u8]>) -> Result<bool, Error>;
    /// Asked for a job of a batch or of a saga before it runs. Some: it ends this
    /// way and does not run.
    async fn gate(&self, _job: &Claimed) -> Result<Option<End>, Error> {
        Ok(None)
    }
    /// `[status, body]` of `engine.work/1`.
    async fn work(&self, call: WorkCall) -> Result<(i64, Vec<u8>), Error>;
    /// Never with the input of a job.
    fn warn(&self, message: &str);
    /// For what repeats while something is down: once in a while for each `kind`.
    fn warn_rarely(&self, kind: &'static str, message: &str);
}
