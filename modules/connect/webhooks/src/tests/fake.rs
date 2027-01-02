//! The store and the job queue in memory, and a client that answers from a list.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use v2_db_use::Time;
use v2_sdk::Error;

use crate::net::{Lost, Net, Post};
use crate::repo::{Delivery, Endpoint, Failure, Repo, Sender, Taken};
use crate::seal::{Renewed, Sealer};

pub(crate) const NOW: Time = Time(1_800_000_000_000_000);

pub(crate) const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

pub(crate) fn sealer() -> Sealer {
    Sealer::new(KEY, "").unwrap()
}

/// (status, why, seconds to the next try, switch off).
pub(crate) type Failed = (i64, String, Option<i64>, bool);

/// A stored call.
pub(crate) struct Call {
    pub(crate) tenant: String,
    keys: Vec<String>,
    pub(crate) body: String,
}

/// The delivery and the endpoint belong to the tenant "acme".
#[derive(Default)]
pub(crate) struct Fake {
    pub(crate) delivery: RefCell<Option<Delivery>>,
    pub(crate) endpoint: RefCell<Option<Endpoint>>,
    pub(crate) sender: RefCell<Option<Sender>>,
    /// Jobs that were put: (seconds, the try).
    pub(crate) jobs: RefCell<Vec<(i64, i64)>>,
    pub(crate) failures: RefCell<Vec<Failed>>,
    pub(crate) dropped: RefCell<Vec<String>>,
    pub(crate) taken: RefCell<Vec<Call>>,
    /// The next record is lost, as in a crash after the send.
    pub(crate) crash: Cell<bool>,
}

impl Repo for Fake {
    async fn delivery(&self, tenant: &str, _id: &str) -> Result<Option<Delivery>, Error> {
        Ok(self.delivery.borrow().clone().filter(|_| tenant == "acme"))
    }

    async fn endpoint(&self, tenant: &str, _id: &str) -> Result<Option<Endpoint>, Error> {
        Ok(self.endpoint.borrow().clone().filter(|_| tenant == "acme"))
    }

    async fn body(&self, _tenant: &str, _event: &str) -> Result<Option<String>, Error> {
        Ok(Some(r#"{"type":"a"}"#.to_owned()))
    }

    async fn later(&self, _tenant: &str, delivery: &Delivery, after: i64) -> Result<(), Error> {
        self.jobs.borrow_mut().push((after, delivery.tries));
        Ok(())
    }

    async fn delivered(&self, _tenant: &str, _delivery: &Delivery, _status: i64) -> Result<(), Error> {
        if self.crash.replace(false) {
            return Err(Error::failed("internal", "crash"));
        }
        if let Some(delivery) = self.delivery.borrow_mut().as_mut() {
            delivery.waiting = false;
        }
        Ok(())
    }

    async fn failed(&self, _tenant: &str, delivery: &Delivery, failure: Failure) -> Result<(), Error> {
        if let Some(stored) = self.delivery.borrow_mut().as_mut() {
            stored.tries = delivery.tries + 1;
            stored.waiting = failure.next.is_some();
        }
        self.failures.borrow_mut().push((failure.status, failure.why, failure.next, failure.off));
        Ok(())
    }

    async fn dropped(&self, _tenant: &str, _delivery: &Delivery, why: &str) -> Result<(), Error> {
        self.dropped.borrow_mut().push(why.to_owned());
        Ok(())
    }

    async fn sender(&self, id: &str) -> Result<Option<Sender>, Error> {
        Ok(self.sender.borrow().clone().filter(|sender| sender.id == id))
    }

    async fn renew_endpoint(&self, _tenant: &str, id: &str, renewed: Renewed) -> Result<(), Error> {
        let mut endpoint = self.endpoint.borrow_mut();
        if let Some(to) = endpoint.as_mut().filter(|to| to.id == id && to.secret == renewed.was) {
            (to.secret, to.old_secret) = (renewed.secret, renewed.old);
        }
        Ok(())
    }

    async fn renew_sender(&self, _tenant: &str, id: &str, renewed: Renewed) -> Result<(), Error> {
        let mut sender = self.sender.borrow_mut();
        if let Some(found) = sender.as_mut().filter(|found| found.id == id && found.secret == renewed.was) {
            (found.secret, found.old_secret) = (renewed.secret, renewed.old);
        }
        Ok(())
    }

    async fn take_once(&self, call: &Taken<'_>) -> Result<bool, Error> {
        let mut taken = self.taken.borrow_mut();
        if call.keys.iter().any(|key| taken.iter().any(|have| have.keys.contains(key))) {
            return Ok(false);
        }
        taken.push(Call { tenant: call.tenant.to_owned(), keys: call.keys.to_vec(), body: call.body.to_owned() });
        Ok(true)
    }

    async fn received(&self, _tenant: &str, _id: &str) -> Result<Option<String>, Error> {
        Ok(None)
    }
}

/// One request that went out: (id, timestamp, signature, body).
pub(crate) type Sent = (String, i64, String, String);

#[derive(Default)]
pub(crate) struct FakeNet {
    pub(crate) answers: RefCell<VecDeque<Result<u16, Lost>>>,
    pub(crate) sent: RefCell<Vec<Sent>>,
}

impl Net for FakeNet {
    async fn post(&self, post: Post<'_>) -> Result<u16, Lost> {
        let one = (post.id.to_owned(), post.timestamp, post.signature.to_owned(), post.body.to_owned());
        self.sent.borrow_mut().push(one);
        self.answers.borrow_mut().pop_front().unwrap_or(Ok(200))
    }
}
