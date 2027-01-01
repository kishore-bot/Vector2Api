//! Takes the jobs of the messages for this process and runs some at once.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinSet;
use v2_sdk::{Error, Growing, Reply, Val};

use crate::app::{App, HANDLE, odd};
use crate::run::{self, End};

/// Seconds of a lease: more than one run takes.
const LEASE: i64 = 120;
const IDLE: Duration = Duration::from_millis(200);
const IDLE_MOST: Duration = Duration::from_secs(1);
/// The longest wait after a fault of the database.
const AFTER_FAULT: Duration = Duration::from_secs(30);

struct Taken {
    id: String,
    token: String,
    tenant: String,
    input: Vec<u8>,
}

fn taken(item: Val) -> Result<Taken, Error> {
    let Val::List(cells) = item else { return Err(odd("jobs.take/1")) };
    let Ok([id, token, _attempt, tenant, _user, _permissions, input]) = <[Val; 7]>::try_from(cells) else {
        return Err(odd("jobs.take/1"));
    };
    let tenant = match tenant {
        Val::Null => String::new(),
        Val::Text(tenant) => tenant,
        _ => return Err(odd("jobs.take/1")),
    };
    match (id, token, input) {
        (Val::Text(id), Val::Text(token), Val::Bytes(input)) => Ok(Taken { id, token, tenant, input }),
        _ => Err(odd("jobs.take/1")),
    }
}

async fn one(app: Arc<App>, job: Taken) {
    let (outcome, class, text) = match run::handle(&app, &job.id, &job.tenant, &job.input).await {
        Ok(End::Done) => ("done", String::new(), String::new()),
        Ok(End::Retry(class, text)) => ("retry", class, text),
        Ok(End::Dead(class, text)) => {
            // The text can name fields of the message, so only the class is logged.
            app.core.warn(&format!("a message was not handled and is in `vector2 jobs dead` ({class})"));
            ("dead", class, text)
        }
        Err(error) => ("retry", error.code().to_owned(), error.message().to_owned()),
    };
    let finish = Val::list([
        Val::from(job.id.as_str()),
        Val::from(job.token.as_str()),
        Val::from(outcome),
        Val::Text(class),
        Val::Text(text),
    ]);
    if let Err(error) = app.jobs.finish.ask(finish).await {
        app.core.warn(&format!("the end of a job was not stored ({}); it runs again", error.code()));
    }
}

async fn take(app: &App, many: usize) -> Result<Vec<Taken>, Error> {
    let args = Val::list([Val::list([Val::from(HANDLE)]), Val::Int(many as i64), Val::Int(LEASE)]);
    match app.jobs.take.ask(args).await? {
        Reply::Value(Val::List(items)) => items.into_iter().map(taken).collect(),
        _ => Err(odd("jobs.take/1")),
    }
}

/// At a stop of the app it takes no new job and returns when the running ones
/// have stored their end.
pub(crate) async fn serve(app: Arc<App>, stop: impl Future<Output = ()>) {
    tokio::pin!(stop);
    let mut running = JoinSet::new();
    let mut idle = IDLE;
    let mut faults = Growing::up_to(AFTER_FAULT);
    loop {
        // Looked at between the takes, never during one.
        tokio::select! {
            biased;
            () = &mut stop => break,
            () = std::future::ready(()) => {}
        }
        while running.try_join_next().is_some() {}
        let free = app.settings.workers.saturating_sub(running.len());
        if free == 0 {
            tokio::select! {
                () = &mut stop => break,
                _ = running.join_next() => continue,
            }
        }
        let found = take(&app, free).await;
        if found.is_ok() {
            faults.reset();
        }
        match found {
            Ok(found) if found.is_empty() => {
                tokio::select! {
                    () = &mut stop => break,
                    () = tokio::time::sleep(idle) => {}
                }
                idle = (idle * 2).min(IDLE_MOST);
            }
            Ok(found) => {
                idle = IDLE;
                for job in found {
                    running.spawn_local(one(Arc::clone(&app), job));
                }
            }
            Err(error) => {
                app.core.warn_rarely("jobs", &format!("jobs cannot be taken ({})", error.code()));
                tokio::select! {
                    () = &mut stop => break,
                    () = tokio::time::sleep(faults.after_fault()) => {}
                }
            }
        }
    }
    while running.join_next().await.is_some() {}
}
