//! The jobs of this module: a mail, an SMS or a push goes out only when the
//! notification is committed.

use std::future::Future;
use std::time::Duration;

use v2_sdk::{Error, Growing, Reply, Val};

use crate::core::{Jobs, Shared};
use crate::errors::odd;
use crate::provider::Way;
use crate::{mail, outbox};

pub(crate) const RETRIES: i64 = 8;
/// Seconds of a lease: more than the deadline of one message.
const LEASE: i64 = 600;
const IDLE: Duration = Duration::from_secs(2);
/// The longest wait after a fault of the database.
const AFTER_FAULT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Mail,
    Phone(Way),
}

impl Kind {
    /// Jobs taken at once, and sent side by side: at most 4. A mail can be sent
    /// again after a crash, so only one is on its way.
    fn at_once(self) -> i64 {
        match self {
            Self::Mail => 1,
            Self::Phone(_) => 4,
        }
    }

    pub(crate) fn job(self) -> &'static str {
        match self {
            Self::Mail => "notify/mail",
            Self::Phone(Way::Sms) => "notify/sms",
            Self::Phone(Way::Push) => "notify/push",
        }
    }
}

pub(crate) async fn put(
    jobs: Jobs,
    transaction: i64,
    tenant: &str,
    kind: Kind,
    input: Vec<u8>,
) -> Result<(), Error> {
    // [name, input, after, key, tenant, user, permissions, retries, priority, transaction]
    let job = Val::list([
        Val::from(kind.job()),
        Val::Bytes(input),
        Val::Null,
        Val::Null,
        Val::from(tenant),
        Val::Null,
        Val::list([]),
        Val::Int(RETRIES),
        Val::Int(0),
        Val::Int(transaction),
    ]);
    match jobs.put.ask(job).await? {
        Reply::Value(Val::Text(_)) => Ok(()),
        _ => Err(odd("jobs.put/1")),
    }
}

pub(crate) struct Taken {
    pub(crate) attempt: i64,
    pub(crate) tenant: String,
    pub(crate) input: Vec<u8>,
}

/// How a job ended: "done", "retry" or "dead", and the word of a fault.
pub(crate) type Ended = (&'static str, String);

async fn one(core: &Shared, jobs: Jobs, kind: Kind, item: Val) -> Result<(), Error> {
    let Val::List(cells) = item else { return Err(odd("jobs.take/1")) };
    let Ok([id, token, attempt, tenant, _, _, input]) = <[Val; 7]>::try_from(cells) else {
        return Err(odd("jobs.take/1"));
    };
    let (Val::Int(attempt), Val::Bytes(input)) = (attempt, input) else { return Err(odd("jobs.take/1")) };
    let tenant = match tenant {
        Val::Text(tenant) => tenant,
        _ => String::new(),
    };
    let taken = Taken { attempt, tenant, input };
    let (outcome, code) = match kind {
        Kind::Mail => mail::run(core, &taken).await,
        Kind::Phone(way) => outbox::run(core, way, &taken).await,
    };
    if !code.is_empty() {
        core.warn(&format!("{}: not sent ({code})", kind.job()));
    }
    let finish = Val::list([id, token, Val::from(outcome), Val::Text(code), Val::from("")]);
    jobs.finish.ask(finish).await.map(drop)
}

async fn take(jobs: Jobs, kind: Kind) -> Result<Vec<Val>, Error> {
    let args = Val::list([Val::list([Val::from(kind.job())]), Val::Int(kind.at_once()), Val::Int(LEASE)]);
    match jobs.take.ask(args).await? {
        Reply::Value(Val::List(items)) => Ok(items),
        _ => Err(odd("jobs.take/1")),
    }
}

/// Sends the waiting messages of one kind until the app stops.
pub(crate) async fn serve(core: Shared, jobs: Jobs, kind: Kind, stop: impl Future<Output = ()>) {
    tokio::pin!(stop);
    let mut faults = Growing::up_to(AFTER_FAULT);
    loop {
        // Looked at between the takes, never during one.
        tokio::select! {
            biased;
            () = &mut stop => return,
            () = std::future::ready(()) => {}
        }
        let found = take(jobs, kind).await;
        if found.is_ok() {
            faults.reset();
        }
        match found {
            Ok(found) if found.is_empty() => tokio::select! {
                () = &mut stop => return,
                () = tokio::time::sleep(IDLE) => {}
            },
            Ok(found) => {
                let mut items = found.into_iter();
                let run = async |item: Option<Val>| match item {
                    Some(item) => one(&core, jobs, kind, item).await,
                    None => Ok(()),
                };
                let [a, b, c, d] = std::array::from_fn(|_| items.next());
                let done = tokio::join!(run(a), run(b), run(c), run(d));
                for error in [done.0, done.1, done.2, done.3].into_iter().filter_map(Result::err) {
                    core.warn(&format!("{}: the end of a job was not stored ({})", kind.job(), error.code()));
                }
            }
            Err(error) => {
                core.warn(&format!("{}: jobs cannot be taken ({})", kind.job(), error.code()));
                tokio::select! {
                    () = &mut stop => return,
                    () = tokio::time::sleep(faults.after_fault()) => {}
                }
            }
        }
    }
}
