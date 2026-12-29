//! Mail for confirmation and reset, through `mail.send/1`. The text holds a link
//! with a code, so it is never logged.

use std::future::Future;
use std::pin::Pin;

use v2_sdk::{Ask, Error, Val};

use crate::secret::Secret;

pub(crate) struct Letter {
    pub(crate) to: String,
    pub(crate) subject: &'static str,
    pub(crate) text: Secret,
}

pub(crate) trait Outbox: Send + Sync {
    fn send(&self, letter: Letter) -> Pin<Box<dyn Future<Output = Result<(), Error>> + '_>>;
}

pub(crate) struct Mailer(pub(crate) Ask);

impl Outbox for Mailer {
    fn send(&self, letter: Letter) -> Pin<Box<dyn Future<Output = Result<(), Error>> + '_>> {
        // The fields of `vector2.mail.Message`, in order, and no key.
        let message = Val::list([
            Val::list([Val::from(letter.to)]),
            Val::from(letter.subject),
            Val::from(letter.text.expose()),
            Val::Null,
            Val::list([]),
            Val::list([]),
            Val::Null,
            Val::list([]),
        ]);
        Box::pin(async move { self.0.ask(Val::list([message, Val::Null])).await.map(drop) })
    }
}
