//! The way "mail": a job of this module, so that a mail goes out only when the
//! notification is committed.

use std::future::Future;
use std::time::Duration;

use v2_sdk::{Error, Reply, Val};

use crate::core::{Core, Mail, Shared};
use crate::errors::odd;
use crate::send::Notice;

const JOB: &str = "notify/mail";
const RETRIES: i64 = 8;
/// Seconds of a lease: more than the deadline of one mail.
const LEASE: i64 = 600;
const IDLE: Duration = Duration::from_secs(2);
const AFTER_FAULT: Duration = Duration::from_secs(30);

pub(crate) async fn put(
    mail: Mail,
    transaction: i64,
    tenant: &str,
    notice: &Notice<'_>,
    address: &str,
) -> Result<(), Error> {
    let input = serde_json::json!([address, notice.title, notice.text, notice.id]).to_string();
    // [name, input, after, key, tenant, user, permissions, retries, priority, transaction]
    let job = Val::list([
        Val::from(JOB),
        Val::Bytes(input.into_bytes()),
        Val::Null,
        Val::Null,
        Val::from(tenant),
        Val::Null,
        Val::list([]),
        Val::Int(RETRIES),
        Val::Int(0),
        Val::Int(transaction),
    ]);
    match mail.put.ask(job).await? {
        Reply::Value(Val::Text(_)) => Ok(()),
        _ => Err(odd("jobs.put/1")),
    }
}

/// The arguments of `mail.send/1` from the input of a job.
fn message(input: &[u8]) -> Option<Val> {
    let [to, subject, text, id]: [String; 4] = serde_json::from_slice(input).ok()?;
    // [to, subject, text, html, cc, bcc, reply_to, attachments]
    let message = Val::list([
        Val::list([Val::Text(to)]),
        Val::Text(subject),
        Val::Text(text),
        Val::Null,
        Val::list([]),
        Val::list([]),
        Val::Null,
        Val::list([]),
    ]);
    Some(Val::list([message, Val::Text(id)]))
}

/// Only a mail that surely did not reach the relay is tried again. The codes are
/// those of `mail.send/1` (`Fault::into_error`): `E_UNCERTAIN` may have arrived.
fn outcome(error: Option<&str>) -> &'static str {
    match error {
        None => "done",
        Some("E_UNAVAILABLE") => "retry",
        Some(_) => "dead",
    }
}

async fn one(core: &Core, mail: Mail, item: Val) -> Result<(), Error> {
    let Val::List(cells) = item else { return Err(odd("jobs.take/1")) };
    let Ok([id, token, _, _, _, _, input]) = <[Val; 7]>::try_from(cells) else {
        return Err(odd("jobs.take/1"));
    };
    let Val::Bytes(input) = input else { return Err(odd("jobs.take/1")) };
    let failed = match message(&input) {
        Some(call) => mail.send.ask(call).await.err(),
        None => Some(Error::failed("bad_job", "the job holds no mail")),
    };
    let code = failed.as_ref().map(Error::code);
    if let Some(code) = code {
        core.warn(&format!("notify: a mail was not sent ({code})"));
    }
    let finish = Val::list([
        id,
        token,
        Val::from(outcome(code)),
        Val::from(code.unwrap_or("")),
        Val::from(""),
    ]);
    mail.finish.ask(finish).await.map(drop)
}

async fn take(mail: Mail) -> Result<Vec<Val>, Error> {
    let args = Val::list([Val::list([Val::from(JOB)]), Val::Int(1), Val::Int(LEASE)]);
    match mail.take.ask(args).await? {
        Reply::Value(Val::List(items)) => Ok(items),
        _ => Err(odd("jobs.take/1")),
    }
}

/// Sends the waiting mails, one after the other, until the app stops.
pub(crate) async fn serve(core: Shared, mail: Mail, stop: impl Future<Output = ()>) {
    tokio::pin!(stop);
    loop {
        // Looked at between the takes, never during one.
        tokio::select! {
            biased;
            () = &mut stop => return,
            () = std::future::ready(()) => {}
        }
        match take(mail).await {
            Ok(found) if found.is_empty() => tokio::select! {
                () = &mut stop => return,
                () = tokio::time::sleep(IDLE) => {}
            },
            Ok(found) => {
                for item in found {
                    if let Err(error) = one(&core, mail, item).await {
                        core.warn(&format!("notify: the end of a mail job was not stored ({})", error.code()));
                    }
                }
            }
            Err(error) => {
                core.warn(&format!("notify: mail jobs cannot be taken ({})", error.code()));
                tokio::select! {
                    () = &mut stop => return,
                    () = tokio::time::sleep(AFTER_FAULT) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{message, outcome};

    #[test]
    fn a_mail_that_may_have_gone_is_not_sent_again() {
        assert_eq!(outcome(None), "done");
        assert_eq!(outcome(Some("E_UNAVAILABLE")), "retry");
        assert_eq!(outcome(Some("E_UNCERTAIN")), "dead");
        assert_eq!(outcome(Some("E_VALIDATION")), "dead");
        assert!(message(br#"["a@example.com","s","t","id"]"#).is_some());
        assert!(message(b"{}").is_none());
    }
}
