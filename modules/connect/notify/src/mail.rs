//! The way "mail": as SMS and push, the address and the text stand in the row of
//! a delivery, and the job holds only its id. `mail.send/1` sends it.

use v2_sdk::{Ask, Error, Val};

use crate::core::Core;
use crate::db::Rows;
use crate::outbox::{self, Carrier};
use crate::provider::{Message, Outcome};
use crate::queue::{Ended, Taken};
use crate::store::NOTICE_THERE;

/// The name of the way in the row of a delivery.
pub(crate) const WAY: &str = "mail";

/// The arguments of `mail.send/1`. `key` makes the Message-ID, the same at each try.
fn call(to: &str, subject: &str, text: &str, key: &str) -> Val {
    // [to, subject, text, html, cc, bcc, reply_to, attachments]
    let message = Val::list([
        Val::list([Val::from(to)]),
        Val::from(subject),
        Val::from(text),
        Val::Null,
        Val::list([]),
        Val::list([]),
        Val::Null,
        Val::list([]),
    ]);
    Val::list([message, Val::from(key)])
}

/// A header takes one line: what breaks it becomes one space.
fn subject(title: &str) -> String {
    let lines = title.split(char::is_control).map(str::trim).filter(|part| !part.is_empty());
    lines.collect::<Vec<_>>().join(" ")
}

/// Only a mail that surely did not reach the relay is tried again. The codes are
/// those of `mail.send/1` (`Fault::into_error`): `E_UNCERTAIN` may have arrived.
fn became(error: Option<&str>) -> Outcome {
    match error {
        None => Outcome::Sent,
        Some("E_UNAVAILABLE") => Outcome::Later,
        Some("E_UNCERTAIN") => Outcome::Unknown,
        Some(_) => Outcome::Failed,
    }
}

/// The mail module as the carrier of one delivery.
struct Mailer<'a> {
    send: Ask,
    delivery: &'a str,
}

impl Carrier for Mailer<'_> {
    /// The Message-ID is the same, so a mailbox can drop the second one.
    fn repeats(&self) -> bool {
        true
    }

    async fn carry(&self, message: Message<'_>) -> Outcome {
        let call = call(message.to, &subject(message.title), message.body, self.delivery);
        became(self.send.ask(call).await.err().as_ref().map(Error::code))
    }
}

/// `[address, title, text, notice]`: the input of a job that an earlier release
/// put. It names no user, so an erase finds only its notice.
fn earlier(input: &[u8]) -> Option<[String; 4]> {
    serde_json::from_slice(input).ok()
}

/// Sends the mail of an earlier job, unless its notice is gone: removed with the
/// data of its user.
async fn run_earlier(core: &Core, taken: &Taken, send: Ask, [to, title, text, notice]: [String; 4]) -> Ended {
    let rows = Rows { core, tenant: &taken.tenant };
    match rows.run(NOTICE_THERE, &[notice.as_str().into()]).await.and_then(|found| found.rows()) {
        Ok(found) if found.is_empty() => return ("done", String::new()),
        Ok(_) => {}
        Err(error) => return ("retry", error.code().to_owned()),
    }
    let failed = send.ask(call(&to, &subject(&title), &text, &notice)).await.err();
    let code = failed.as_ref().map(Error::code);
    let outcome = match became(code) {
        Outcome::Sent => "done",
        Outcome::Later => "retry",
        _ => "dead",
    };
    (outcome, code.unwrap_or("").to_owned())
}

pub(crate) async fn run(core: &Core, taken: &Taken) -> Ended {
    let bad = || ("dead", "bad_job".to_owned());
    let Some(send) = core.mail else { return bad() };
    if taken.input.starts_with(b"[") {
        return match earlier(&taken.input) {
            Some(mail) => run_earlier(core, taken, send, mail).await,
            None => bad(),
        };
    }
    let Ok(id) = std::str::from_utf8(&taken.input) else { return bad() };
    let rows = Rows { core, tenant: &taken.tenant };
    outbox::deliver(&rows, &Mailer { send, delivery: id }, id, taken.attempt).await
}

#[cfg(test)]
mod tests {
    use super::{became, earlier, subject};

    #[test]
    fn a_title_of_more_than_one_line_is_one_line_as_a_subject() {
        assert_eq!(subject("Paid:\r\n\torder 7\n"), "Paid: order 7");
        assert_eq!(subject("Paid: order 7"), "Paid: order 7");
    }
    use crate::provider::Outcome;

    #[test]
    fn a_mail_that_may_have_gone_is_not_sent_again() {
        assert_eq!(became(None), Outcome::Sent);
        assert_eq!(became(Some("E_UNAVAILABLE")), Outcome::Later);
        assert_eq!(became(Some("E_UNCERTAIN")), Outcome::Unknown);
        assert_eq!(became(Some("E_VALIDATION")), Outcome::Failed);
    }

    #[test]
    fn a_job_of_an_earlier_release_is_read() {
        assert!(earlier(br#"["a@example.com","s","t","id"]"#).is_some());
        assert!(earlier(b"{}").is_none());
    }
}
