use std::cell::RefCell;
use std::sync::Arc;

use v2_sdk::Error;

use super::settle;
use crate::intake::Taken;
use crate::link::{Fault, Link, Outgoing, Received};
use crate::run::Halt;

/// A link that notes what was settled. A token is `(partition, number)`; with
/// `ordered` the messages of a partition must stay in order, as in Kafka.
#[derive(Default)]
struct Noted {
    ordered: bool,
    acked: RefCell<Vec<u32>>,
    later: RefCell<Vec<u32>>,
}

impl Link for Noted {
    type Token = (i32, u32);

    async fn send(&self, _message: &Outgoing<'_>) -> Result<(), Fault> {
        Ok(())
    }

    async fn receive(&self, _most: usize) -> Result<Vec<Received<(i32, u32)>>, Fault> {
        Ok(Vec::new())
    }

    async fn ack(&self, token: (i32, u32), _poison: bool) -> Result<(), Fault> {
        self.acked.borrow_mut().push(token.1);
        Ok(())
    }

    async fn later(&self, tokens: Vec<(i32, u32)>) -> Result<(), Fault> {
        self.later.borrow_mut().extend(tokens.into_iter().map(|token| token.1));
        Ok(())
    }

    fn lane(&self, token: &(i32, u32)) -> Option<(Arc<str>, i32)> {
        self.ordered.then(|| (Arc::from("orders"), token.0))
    }

    async fn close(self) {}
}

/// Settles messages given as `(tenant, partition)`, numbered from 0. Those of
/// the tenant "full" cannot be stored. Gives the numbers that were tried.
async fn run(link: &Noted, messages: &[(&str, i32)]) -> Vec<u32> {
    let messages = messages.iter().zip(0..).map(|(&(tenant, partition), number)| Received {
        source: "orders".to_owned(),
        body: Vec::new(),
        tenant: Some(tenant.to_owned()),
        key: None,
        signature: None,
        token: (partition, number),
    });
    let tried = RefCell::new(Vec::new());
    let take = async |message: &Received<(i32, u32)>| {
        tried.borrow_mut().push(message.token.1);
        match message.tenant.as_deref() {
            Some(tenant) if tenant == "full" || tenant.starts_with("down") => Taken::Again(Error::refused("E_UNAVAILABLE", "full")),
            _ => Taken::Stored,
        }
    };
    let halt = Halt(tokio::sync::watch::Sender::new(false));
    settle(link, &halt, messages.collect(), take, |_, _| {}).await;
    tried.into_inner()
}

#[tokio::test]
async fn a_tenant_that_is_full_does_not_hold_up_the_others() {
    let link = Noted::default();
    let tried = run(&link, &[("full", 0), ("ann", 0), ("full", 0), ("bob", 0)]).await;
    assert_eq!(*link.acked.borrow(), [1, 3]);
    assert_eq!(*link.later.borrow(), [0, 2]);
    // What comes behind a refused one of the same tenant is not even tried.
    assert_eq!(tried, [0, 1, 3]);
}

#[tokio::test]
async fn when_no_sender_can_be_stored_the_rest_is_not_tried() {
    let link = Noted::default();
    // As with a database that is away: every one of another tenant fails too.
    let tried = run(&link, &[("down-1", 0), ("down-2", 0), ("down-3", 0), ("down-4", 0), ("ann", 0)]).await;
    assert_eq!(tried, [0, 1, 2]);
    assert_eq!(*link.later.borrow(), [0, 1, 2, 3, 4]);
    assert!(link.acked.borrow().is_empty());
}

#[tokio::test]
async fn nothing_behind_a_refused_one_of_a_partition_is_settled() {
    let link = Noted { ordered: true, ..Noted::default() };
    let tried = run(&link, &[("full", 0), ("ann", 0), ("bob", 1)]).await;
    assert_eq!(*link.acked.borrow(), [2]);
    assert_eq!(*link.later.borrow(), [0, 1]);
    assert_eq!(tried, [0, 2]);
}
