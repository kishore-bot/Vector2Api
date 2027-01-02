//! A delivery is sent once, whatever fails.

use std::cell::{Cell, RefCell};

use v2_sdk::Error;

use super::providers::{TO, twilio};
use super::server::start;
use crate::outbox::{Book, Carrier, Delivery, FAILED, REFUSED, SENDING, SENT, UNKNOWN, WAITING, deliver};
use crate::provider::{Message, Outcome, Provider, Sending};

/// One delivery: its state, and what stays of the receiver.
struct One {
    state: RefCell<String>,
    reason: RefCell<String>,
    receiver: RefCell<String>,
    /// The database is away when the end is written.
    broken: Cell<bool>,
}

impl One {
    fn waiting() -> Self {
        Self {
            state: RefCell::new(WAITING.to_owned()),
            reason: RefCell::default(),
            receiver: RefCell::new(TO.to_owned()),
            broken: Cell::new(false),
        }
    }
}

impl Book for One {
    async fn read(&self, id: &str) -> Result<Option<Delivery>, Error> {
        let receiver = self.receiver.borrow().clone();
        Ok((id == "d").then(|| Delivery { receiver, title: String::new(), body: "text".into() }))
    }
    async fn step(&self, _id: &str, from: &str, to: &str) -> Result<bool, Error> {
        let found = *self.state.borrow() == from;
        if found {
            *self.state.borrow_mut() = to.to_owned();
        }
        Ok(found)
    }
    async fn close(&self, _id: &str, state: &str, reason: &str, receiver: &str) -> Result<(), Error> {
        if self.broken.get() {
            return Err(Error::failed("unavailable", "away"));
        }
        *self.state.borrow_mut() = state.to_owned();
        *self.reason.borrow_mut() = reason.to_owned();
        *self.receiver.borrow_mut() = receiver.to_owned();
        Ok(())
    }
}

#[tokio::test]
async fn a_yes_is_never_sent_again_even_when_it_cannot_be_stored() {
    let server = start(&[(201, "{}"), (201, "{}")]).await;
    let (book, provider) = (One::waiting(), twilio(&server.url));
    book.broken.set(true);
    assert_eq!(deliver(&book, &provider, "d", 1).await.0, "retry");
    assert_eq!(deliver(&book, &provider, "d", 2).await.0, "retry");
    book.broken.set(false);
    assert_eq!(deliver(&book, &provider, "d", 3).await.0, "done");
    assert_eq!(*book.state.borrow(), UNKNOWN);
    assert_eq!(server.seen.lock().unwrap().len(), 1);

    let book = One::waiting();
    assert_eq!(deliver(&book, &provider, "d", 1).await.0, "done");
    assert_eq!(deliver(&book, &provider, "d", 2).await.0, "done");
    assert_eq!((book.state.borrow().as_str(), book.receiver.borrow().as_str()), (SENT, ""));
    assert_eq!(server.seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_refusal_for_good_is_kept_and_not_tried_again() {
    let server = start(&[(400, r#"{"code":21211}"#)]).await;
    let (book, provider) = (One::waiting(), twilio(&server.url));
    let ended = deliver(&book, &provider, "d", 1).await;
    assert_eq!(ended, ("dead", "bad_number".to_owned()));
    assert_eq!(*book.state.borrow(), REFUSED);
    assert_eq!(*book.receiver.borrow(), TO);
    assert_eq!(deliver(&book, &provider, "d", 2).await.0, "done");
    assert_eq!(server.seen.lock().unwrap().len(), 1);
    // Erased with the data of its user: nothing is sent.
    assert_eq!(deliver(&One::waiting(), &provider, "gone", 1).await.0, "done");
    assert_eq!(server.seen.lock().unwrap().len(), 1);
}

/// As the mail module: what stopped in the middle goes again.
struct Mails(Cell<u32>);

impl Carrier for Mails {
    fn repeats(&self) -> bool {
        true
    }
    async fn carry(&self, _message: Message<'_>) -> Outcome {
        self.0.set(self.0.get() + 1);
        Outcome::Sent
    }
}

#[tokio::test]
async fn a_mail_that_stopped_in_the_middle_goes_again_and_a_sent_one_does_not() {
    let (book, mails) = (One::waiting(), Mails(Cell::new(0)));
    *book.state.borrow_mut() = SENDING.to_owned();
    assert_eq!(deliver(&book, &mails, "d", 2).await.0, "done");
    assert_eq!((book.state.borrow().as_str(), mails.0.get()), (SENT, 1));
    assert_eq!(deliver(&book, &mails, "d", 3).await.0, "done");
    assert_eq!(mails.0.get(), 1);
}

/// Another provider behind the same contract: it counts and says "later".
struct Busy(std::sync::atomic::AtomicU32);

impl Provider for Busy {
    fn send<'a>(&'a self, _message: Message<'a>) -> Sending<'a> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Box::pin(async { Outcome::Later })
    }
}

#[tokio::test]
async fn what_was_not_taken_is_tried_again_up_to_the_last_try() {
    let (book, provider) = (One::waiting(), Busy(0.into()));
    for attempt in 1..=8 {
        assert_eq!(deliver(&book, &provider, "d", attempt).await.0, "retry");
        assert_eq!(*book.state.borrow(), WAITING);
    }
    assert_eq!(deliver(&book, &provider, "d", 9).await.0, "dead");
    assert_eq!(*book.state.borrow(), FAILED);
    assert_eq!(provider.0.into_inner(), 9);
}
