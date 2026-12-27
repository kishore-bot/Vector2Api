//! The way "mail": the input of its job, and the send through `mail.send/1`.

use v2_sdk::{Error, Val};

use crate::core::Core;
use crate::queue::{Ended, Taken};
use crate::send::Notice;

pub(crate) fn input(notice: &Notice<'_>, address: &str) -> Vec<u8> {
    serde_json::json!([address, notice.title, notice.text, notice.id]).to_string().into_bytes()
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

pub(crate) async fn run(core: &Core, taken: &Taken) -> Ended {
    let failed = match (core.mail, message(&taken.input)) {
        (Some(send), Some(call)) => send.ask(call).await.err(),
        _ => Some(Error::failed("bad_job", "the job holds no mail")),
    };
    let code = failed.as_ref().map(Error::code);
    (outcome(code), code.unwrap_or("").to_owned())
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
