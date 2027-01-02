//! A large document is stored by a job when the module `jobs` is in use. The text
//! waits in a table of this module, because a job takes only a small input; the
//! job names the row. One runner in each process takes one job at a time.

use std::future::Future;
use std::time::Duration;

use v2_db_use::Param;
use v2_sdk::{Error, Growing, Reply, Val};

use crate::core::{Asker, Core, Jobs, Shared};
use crate::errors::{SUPERSEDED, invalid, odd, superseded};
use crate::put::{self, Doc};
use crate::store::functions::{QUEUE, QUEUED, UNQUEUE};
use crate::store::tables::{BODY, DAY, SOURCE, USER};

const NAME: &str = "rag/put";
const RETRIES: i64 = 5;
/// Seconds of a lease, renewed while the document is stored.
const LEASE: i64 = 300;
const RENEW_EVERY: Duration = Duration::from_secs(100);
const IDLE: Duration = Duration::from_secs(2);
/// The longest wait after a fault of the database.
const AFTER_FAULT: Duration = Duration::from_secs(30);

/// Whether this put may wait in the place of `waiting`, the source and text that
/// wait under the same version: the job that reads them first would else remove
/// the second text unread.
fn takes_the_place(waiting: Option<(&str, &str)>, source: &str, text: &str) -> Result<(), Error> {
    match waiting {
        Some(waiting) if waiting != (source, text) => {
            Err(superseded("Other text waits under this version. Use a newer version."))
        }
        _ => Ok(()),
    }
}

/// Stores the text and its job together, or neither.
pub(crate) async fn add(core: &Core, jobs: Jobs, asker: &Asker, doc: &Doc) -> Result<String, Error> {
    let Reply::Value(Val::Text(entry)) = jobs.open.ask(Val::list([])).await? else {
        return Err(odd("jobs.open/1"));
    };
    if entry != core.settings.database {
        return Err(invalid("set [rag] database and [jobs] database to the same entry"));
    }
    let row: [Param; 6] = [
        doc.document.as_str().into(),
        doc.version.into(),
        doc.source.as_str().into(),
        doc.dated.clone().into(),
        asker.user.as_str().into(),
        doc.text.as_str().into(),
    ];
    let input = serde_json::json!({"document": doc.document, "version": doc.version}).to_string();
    core.store
        .transaction(async |transaction| {
            let which = [doc.document.as_str().into(), doc.version.into()];
            let rows = transaction.run(QUEUED, Some(&asker.tenant), &which).await?.rows()?;
            if let Some(row) = rows.first() {
                let (source, text): (String, String) = (row.get(SOURCE)?, row.get(BODY)?);
                takes_the_place(Some((&source, &text)), &doc.source, &doc.text)?;
            }
            transaction.run(QUEUE, Some(&asker.tenant), &row).await?;
            // [name, input, after, key, tenant, user, permissions, retries, priority, transaction]
            let job = Val::list([
                Val::from(NAME),
                Val::Bytes(input.into_bytes()),
                Val::Null,
                Val::Null,
                Val::from(asker.tenant.as_str()),
                Val::from(asker.user.as_str()),
                Val::list([]),
                Val::Int(RETRIES),
                Val::Int(0),
                Val::Int(transaction.id()),
            ]);
            match jobs.put.ask(job).await? {
                Reply::Value(Val::Text(id)) => Ok(id),
                _ => Err(odd("jobs.put/1")),
            }
        })
        .await
}

/// A job as `jobs.take/1` gives it.
struct Taken {
    id: String,
    token: String,
    attempt: i64,
    tenant: String,
    input: Vec<u8>,
}

fn taken(item: Val) -> Result<Taken, Error> {
    let Val::List(cells) = item else { return Err(odd("jobs.take/1")) };
    let Ok([id, token, attempt, tenant, _user, _permissions, input]) = <[Val; 7]>::try_from(cells) else {
        return Err(odd("jobs.take/1"));
    };
    match (id, token, attempt, input) {
        (Val::Text(id), Val::Text(token), Val::Int(attempt), Val::Bytes(input)) => {
            let tenant = match tenant {
                Val::Text(tenant) => tenant,
                _ => String::new(),
            };
            Ok(Taken { id, token, attempt, tenant, input })
        }
        _ => Err(odd("jobs.take/1")),
    }
}

fn named(input: &[u8]) -> Result<(String, i64), Error> {
    let value: serde_json::Value = serde_json::from_slice(input).map_err(|_| invalid("the job input is not JSON"))?;
    match (value["document"].as_str(), value["version"].as_i64()) {
        (Some(document), Some(version)) => Ok((document.to_owned(), version)),
        _ => Err(invalid("the job input names no document and version")),
    }
}

/// How the job ended, for `jobs.finish/1`.
enum End {
    Done,
    Retry(Error),
    Dead(Error),
}

/// Stores the waiting text. A row that is gone was removed or passed by a newer one.
async fn store(core: &Core, job: &Taken, document: &str, version: i64) -> Result<(), Error> {
    let tenant = job.tenant.as_str();
    let found = core.store.run(QUEUED, None, Some(tenant), &[document.into(), version.into()]).await?;
    let rows = found.rows()?;
    let Some(row) = rows.first() else { return Ok(()) };
    let asker = Asker::stored(job.tenant.clone(), row.get(USER)?);
    let doc = Doc {
        document: document.to_owned(),
        text: row.get(BODY)?,
        source: row.get(SOURCE)?,
        version,
        dated: row.get(DAY)?,
    };
    put::put(core, &asker, &doc, false).await.map(drop)
}

async fn work(core: &Core, job: &Taken) -> End {
    let Ok((document, version)) = named(&job.input) else {
        return End::Dead(invalid("the job input names no document"));
    };
    if job.tenant.is_empty() {
        return End::Dead(invalid("the job has no tenant"));
    }
    let end = match store(core, job, &document, version).await {
        Ok(()) => End::Done,
        // A newer version or other content won.
        Err(error) if error.code() == SUPERSEDED => End::Done,
        Err(error) if error.code() == "E_VALIDATION" => End::Dead(error),
        Err(error) if job.attempt <= RETRIES => return End::Retry(error),
        Err(error) => End::Dead(error),
    };
    let gone = [document.into(), version.into()];
    if let Err(error) = core.store.run(UNQUEUE, None, Some(&job.tenant), &gone).await {
        core.warn(&format!("rag: a queued text could not be removed ({})", error.code()));
    }
    end
}

/// Runs the job and renews its lease while it takes.
async fn one(core: &Core, jobs: Jobs, job: Taken) {
    let held = Val::list([Val::from(job.id.as_str()), Val::from(job.token.as_str()), Val::Int(LEASE)]);
    let running = work(core, &job);
    tokio::pin!(running);
    let end = loop {
        tokio::select! {
            end = &mut running => break end,
            () = tokio::time::sleep(RENEW_EVERY) => {
                match jobs.renew.ask(held.clone()).await {
                    // Another worker has the job now: stop, or both pay for it.
                    Ok(Reply::Value(Val::Bool(false))) => return,
                    Ok(_) => {}
                    Err(error) => core.warn(&format!("rag: the lease of a job was not renewed ({})", error.code())),
                }
            }
        }
    };
    let (outcome, class, text) = match &end {
        End::Done => ("done", "", String::new()),
        End::Retry(error) => ("retry", error.code(), error.message().to_owned()),
        End::Dead(error) => ("dead", error.code(), error.message().to_owned()),
    };
    let finish = Val::list([
        Val::from(job.id.as_str()),
        Val::from(job.token.as_str()),
        Val::from(outcome),
        Val::from(class),
        Val::Text(text),
    ]);
    if let Err(error) = jobs.finish.ask(finish).await {
        core.warn(&format!("rag: the end of a job was not stored ({}); it runs again", error.code()));
    }
}

async fn take(jobs: Jobs) -> Result<Vec<Taken>, Error> {
    let args = Val::list([Val::list([Val::from(NAME)]), Val::Int(1), Val::Int(LEASE)]);
    match jobs.take.ask(args).await? {
        Reply::Value(Val::List(items)) => items.into_iter().map(taken).collect(),
        _ => Err(odd("jobs.take/1")),
    }
}

/// The runner of this process, until the app stops.
pub(crate) async fn serve(core: Shared, jobs: Jobs, stop: impl Future<Output = ()>) {
    tokio::pin!(stop);
    let mut faults = Growing::up_to(AFTER_FAULT);
    loop {
        // Looked at between the takes, never during one.
        tokio::select! {
            biased;
            () = &mut stop => return,
            () = std::future::ready(()) => {}
        }
        let found = take(jobs).await;
        if found.is_ok() {
            faults.reset();
        }
        match found {
            Ok(found) if found.is_empty() => tokio::select! {
                () = &mut stop => return,
                () = tokio::time::sleep(IDLE) => {}
            },
            Ok(found) => {
                for job in found {
                    one(&core, jobs, job).await;
                }
            }
            Err(error) => {
                core.warn(&format!("rag: queued documents cannot be taken ({})", error.code()));
                tokio::select! {
                    () = &mut stop => return,
                    () = tokio::time::sleep(faults.after_fault()) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_names_its_document_and_nothing_else_is_taken() {
        assert_eq!(named(br#"{"document":"d","version":3}"#).unwrap(), ("d".to_owned(), 3));
        assert!(named(b"{}").is_err());
        assert!(named(b"x").is_err());
    }

    #[test]
    fn other_text_does_not_replace_what_waits_under_the_same_version() {
        assert!(takes_the_place(None, "manuals", "a").is_ok());
        assert!(takes_the_place(Some(("manuals", "a")), "manuals", "a").is_ok());
        for other in [("manuals", "b"), ("rules", "a")] {
            assert_eq!(takes_the_place(Some(other), "manuals", "a").unwrap_err().code(), SUPERSEDED);
        }
    }

    #[test]
    fn an_asker_of_a_row_has_the_form_of_the_engine() {
        let asker = Asker::stored("acme".into(), String::new());
        let Val::List(cells) = asker.cell else { panic!("a list") };
        assert_eq!(cells[1..3], [Val::from("acme"), Val::from("rag")]);
    }
}
