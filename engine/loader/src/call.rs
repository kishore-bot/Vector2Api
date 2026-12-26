//! A call from the app to a module, as an owned future. It keeps the set alive.
//! Dropping it before the answer cancels the call; the answer still comes and is
//! dropped.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use v2_abi::Answer;

use crate::answer::{CallError, into_result};
use std::sync::Weak;

use crate::route::route;
use crate::set::Set;
use crate::waiter::Completion;

/// Cancels a call that was started with [`Set::call_with_cancel`]. It holds the set
/// weakly, so a call that waits never keeps a closing set open.
pub struct Cancel {
    set: Weak<Set>,
    target: u32,
    ticket: u64,
}

impl Cancel {
    pub(crate) fn new(set: Weak<Set>, target: u32, ticket: u64) -> Self {
        Self { set, target, ticket }
    }

    /// Stops waiting for the answer and asks the module to stop. The callback is not
    /// called after this; the answer that still comes is dropped. Does nothing after
    /// the answer, or on a second call.
    pub fn cancel(&self) {
        let Some(set) = self.set.upgrade() else {
            return;
        };
        if let Some((provider, core, instance, _)) = route(&set.registry, self.target)
            && core.abandon(self.ticket)
        {
            // SAFETY: the set is open while it is upgraded; the ticket was waiting.
            unsafe { (provider.module.cancel)(instance, self.ticket) };
        }
    }
}

pub struct Call {
    inner: Inner,
}

enum Inner {
    /// The module answered at once, or the call could not start.
    Now(Option<Answer>),
    Later(Later),
}

struct Later {
    set: Arc<Set>,
    target: u32,
    ticket: u64,
    completion: Arc<Completion>,
    finished: bool,
}

impl Call {
    pub(crate) fn now(answer: Answer) -> Self {
        Self {
            inner: Inner::Now(Some(answer)),
        }
    }

    pub(crate) fn later(set: Arc<Set>, target: u32, ticket: u64, completion: Arc<Completion>) -> Self {
        Self {
            inner: Inner::Later(Later {
                set,
                target,
                ticket,
                completion,
                finished: false,
            }),
        }
    }
}

impl Future for Call {
    type Output = Result<Answer, CallError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match &mut self.get_mut().inner {
            Inner::Now(answer) => {
                let answer = answer.take().unwrap_or(Answer::EMPTY);
                Poll::Ready(into_result(answer))
            }
            Inner::Later(later) => match later.completion.poll(cx.waker()) {
                Some(answer) => {
                    later.finished = true;
                    Poll::Ready(into_result(answer))
                }
                None => Poll::Pending,
            },
        }
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        if let Inner::Later(later) = &self.inner {
            if later.finished {
                return;
            }
            if let Some((provider, core, instance, _)) = route(&later.set.registry, later.target) {
                core.abandon(later.ticket);
                // SAFETY: the set is alive, because this call holds it.
                unsafe { (provider.module.cancel)(instance, later.ticket) };
            }
        }
    }
}
