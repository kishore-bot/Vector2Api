//! The paid calls whose handler runs now. The engine gets a ticket from the step
//! before, and gives it back once with how the handler ended. The life of the
//! payment waits in between, as the [`Runner`] of the flow.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;
use v2_sdk::Error;

use crate::flow::Reply;
use crate::repo::{Ran, Runner};

/// What the step before answers: run the handler, or this.
pub(crate) enum First {
    Run(i64),
    Answer(Reply),
}

/// A handler that runs: where its end goes, and where the last answer comes from.
pub(crate) struct Waiting {
    pub(crate) ended: oneshot::Sender<(i64, Vec<u8>)>,
    pub(crate) last: oneshot::Receiver<Reply>,
}

#[derive(Default)]
pub(crate) struct Tickets {
    next: AtomicI64,
    waiting: Mutex<HashMap<i64, Waiting>>,
}

impl Tickets {
    fn lock(&self) -> MutexGuard<'_, HashMap<i64, Waiting>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn take(&self, ticket: i64) -> Option<Waiting> {
        self.lock().remove(&ticket)
    }
}

/// The handler of one call, as the flow runs it.
pub(crate) struct Gate {
    pub(crate) tickets: Arc<Tickets>,
    /// Taken by the run; still there when the flow ends without one.
    pub(crate) first: Mutex<Option<oneshot::Sender<First>>>,
    pub(crate) last: Mutex<Option<oneshot::Receiver<Reply>>>,
    pub(crate) limit: Duration,
}

fn taken<T>(place: &Mutex<Option<T>>) -> Option<T> {
    place.lock().unwrap_or_else(PoisonError::into_inner).take()
}

impl Runner for Gate {
    /// The input is not used: the engine has the request of the handler.
    async fn run(&self, _input: &[u8]) -> Ran {
        let gone = || Ran::NotRun(Error::refused("E_UNAVAILABLE", "the call ended before it started"));
        let (Some(first), Some(last)) = (taken(&self.first), taken(&self.last)) else { return gone() };
        let (ended, end) = oneshot::channel();
        let ticket = self.tickets.next.fetch_add(1, Ordering::Relaxed);
        self.tickets.lock().insert(ticket, Waiting { ended, last });
        if first.send(First::Run(ticket)).is_err() {
            drop(self.tickets.take(ticket));
            return gone();
        }
        match tokio::time::timeout(self.limit, end).await {
            Ok(Ok((status, body))) => Ran::Done(status, body),
            // It may have run: the payment is not settled and not used again.
            _ => {
                drop(self.tickets.take(ticket));
                Ran::Broken
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate(limit: Duration) -> (Arc<Gate>, oneshot::Receiver<First>) {
        let (first, started) = oneshot::channel();
        let (_, last) = oneshot::channel();
        let gate = Gate {
            tickets: Arc::default(),
            first: Mutex::new(Some(first)),
            last: Mutex::new(Some(last)),
            limit,
        };
        (Arc::new(gate), started)
    }

    #[tokio::test]
    async fn the_run_ends_with_what_the_ticket_brings_back() {
        let (gate, started) = gate(Duration::from_secs(5));
        let run = tokio::spawn({
            let gate = Arc::clone(&gate);
            async move { gate.run(b"").await }
        });
        let Ok(First::Run(ticket)) = started.await else { panic!("no ticket") };
        let waiting = gate.tickets.take(ticket).expect("waits");
        waiting.ended.send((201, b"ok".to_vec())).expect("the run listens");
        assert!(matches!(run.await, Ok(Ran::Done(201, body)) if body == b"ok"));
    }

    #[tokio::test]
    async fn a_ticket_that_never_comes_back_is_a_broken_run() {
        let (gate, started) = gate(Duration::from_millis(10));
        let run = gate.run(b"").await;
        assert!(matches!(run, Ran::Broken));
        let Ok(First::Run(ticket)) = started.await else { panic!("no ticket") };
        assert!(gate.tickets.take(ticket).is_none());
    }

    #[tokio::test]
    async fn a_step_that_left_runs_nothing() {
        let (gate, started) = gate(Duration::from_secs(5));
        drop(started);
        assert!(matches!(gate.run(b"").await, Ran::NotRun(_)));
    }
}
