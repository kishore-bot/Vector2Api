//! What the app would have sent, and the jobs it put in. The modules keep it;
//! this asks them, because only a module may ask their private services.

use v2_sdk::{Ask, Call, Error, Reply, Uses, Val, Work};

use crate::serve::State;

/// The places in `uses` of module.toml, after `engine.routes/1` and `engine.call/1`.
const MAILS: usize = 2;
const CALLS: usize = 3;
const ANSWER: usize = 4;
const JOBS: usize = 5;
const RUN_JOBS: usize = 6;
const MESSAGES: usize = 7;
const DATABASE: usize = 8;

/// The services of the modules that are in the app.
pub(crate) struct Keepers([Option<Ask>; 7]);

impl Keepers {
    pub(crate) fn open(uses: Uses) -> Result<Self, Error> {
        let ask = |at| uses.maybe_ask(at);
        Ok(Self([ask(MAILS)?, ask(CALLS)?, ask(ANSWER)?, ask(JOBS)?, ask(RUN_JOBS)?, ask(MESSAGES)?, ask(DATABASE)?]))
    }

    fn of(&self, place: usize, module: &str) -> Result<Ask, Error> {
        self.0[place - MAILS].ok_or_else(|| {
            Error::refused("E_VALIDATION", format!("this app has no module {module}: add it to [modules] use"))
        })
    }
}

/// `testing.sent/1` `[what]`: "mails", "calls", "jobs" or "messages", as JSON.
pub(crate) fn sent(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        state.files()?;
        let (place, module) = match call.args()?.text(0)? {
            "mails" => (MAILS, "mail"),
            "calls" => (CALLS, "http"),
            "jobs" => (JOBS, "jobs"),
            "messages" => (MESSAGES, "notify"),
            _ => return Err(Error::refused("E_VALIDATION", "read mails, calls, jobs or messages")),
        };
        state.keepers.of(place, module)?.ask(Val::list([])).await
    })
}

/// `testing.answer/1` `[method, url, status, body BYTES]`: the answer of a call.
pub(crate) fn answer(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        state.files()?;
        let args = call.args()?;
        let values = Val::list([
            Val::from(args.text(0)?),
            Val::from(args.text(1)?),
            Val::Int(args.int(2)?),
            Val::from(args.bytes(3)?.to_vec()),
        ]);
        state.keepers.of(ANSWER, "http")?.ask(values).await.map(|_| Reply::Nothing)
    })
}

/// `testing.database/1` `[step, entry, name]`: makes or drops the database of
/// one test.
pub(crate) fn database(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        state.files()?;
        let args = call.args()?;
        let values = Val::list([
            Val::from(args.text(0)?),
            Val::from(args.text(1)?),
            Val::from(args.text(2)?),
            Val::from(state.flavor()),
        ]);
        state.keepers.of(DATABASE, "postgres")?.ask(values).await.map(|_| Reply::Nothing)
    })
}

/// `testing.run_jobs/1`: runs what is due and says how each job ended.
pub(crate) fn run_jobs(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        state.files()?;
        state.keepers.of(RUN_JOBS, "jobs")?.ask(Val::list([])).await
    })
}
