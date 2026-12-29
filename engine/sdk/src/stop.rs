//! The stop of the app, as the thread of an instance sees it: work that asks
//! with `stopping()` is waited for, and so is a [`Hold`].

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::sync::watch;

use crate::worker::{Hold, Inbox};

struct Here {
    begun: watch::Sender<bool>,
    /// The requests and the work of the app have ended.
    drained: watch::Sender<bool>,
    inbox: Arc<Inbox>,
}

thread_local! {
    static HERE: RefCell<Option<Here>> = const { RefCell::new(None) };
    /// Whether the task that is polled now called `stopping()`.
    static ASKED: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn enter(inbox: Arc<Inbox>) {
    HERE.set(Some(Here { begun: watch::Sender::new(false), drained: watch::Sender::new(false), inbox }));
}

pub(crate) fn leave() {
    drop(HERE.take());
}

/// Wakes all who wait for the stop.
pub(crate) fn begin() {
    HERE.with_borrow(|here| {
        if let Some(here) = here {
            here.begun.send_replace(true);
        }
    });
}

/// The engine asks for the answer of `stopped`.
pub(crate) fn end() {
    HERE.with_borrow(|here| {
        if let Some(here) = here {
            here.drained.send_replace(true);
        }
    });
}

pub(crate) fn stopping() -> impl Future<Output = ()> + use<> {
    waiting(|here| &here.begun)
}

pub(crate) fn drained() -> impl Future<Output = ()> + use<> {
    waiting(|here| &here.drained)
}

fn waiting(of: fn(&Here) -> &watch::Sender<bool>) -> impl Future<Output = ()> + use<> {
    ASKED.set(true);
    let receiver = HERE.with_borrow(|here| here.as_ref().map(|here| of(here).subscribe()));
    async move {
        // Also here: the call may have been made outside of the task that waits.
        ASKED.set(true);
        match receiver {
            // An error means that the thread ends, which is a stop too.
            Some(mut receiver) => drop(receiver.wait_for(|begun| *begun).await),
            // Not the thread of an instance: no stop ever comes.
            None => std::future::pending().await,
        }
    }
}

/// Makes a stop wait for work that is not one of the module's own tasks, such
/// as a commit that runs in a task of its own so that no caller can cut it.
/// Call it on the thread of the instance, and drop the hold when the work ended.
/// `None` on any other thread.
#[must_use]
pub fn hold() -> Option<Hold> {
    HERE.with_borrow(|here| here.as_ref().map(|here| here.inbox.hold()))
}

/// A task of the module's own. Once it has asked for the stop, a stop waits
/// until it has ended.
pub(crate) struct Tracked<F> {
    work: Pin<Box<F>>,
    hold: Option<Hold>,
}

impl<F: Future> Tracked<F> {
    pub(crate) fn new(work: F) -> Self {
        Self { work: Box::pin(work), hold: None }
    }
}

impl<F: Future> Future for Tracked<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let this = self.get_mut();
        ASKED.set(false);
        let result = this.work.as_mut().poll(cx);
        if ASKED.replace(false) && this.hold.is_none() {
            this.hold = hold();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_work_that_asked_for_the_stop_is_waited_for() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
        tokio::task::LocalSet::new().block_on(&runtime, async {
            let inbox = Arc::new(Inbox::new(1));
            enter(Arc::clone(&inbox));
            tokio::task::spawn_local(Tracked::new(std::future::pending::<()>()));
            tokio::task::yield_now().await;
            assert!(!inbox.held());
            let waits = tokio::task::spawn_local(Tracked::new(stopping()));
            tokio::task::yield_now().await;
            assert!(inbox.held());
            begin();
            waits.await.expect("ends");
            assert!(!inbox.held());
            leave();
        });
    }
}
