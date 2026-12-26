//! What an async service gets: its instance, the host to ask other modules, and its
//! arguments. Its work is polled on the thread of the instance.

use std::future::Future;
use std::panic::{self, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use crate::ask::AsyncHost;
use crate::args::Args;
use crate::arena::Arena;
use crate::error::Error;
use crate::reply::Reply;

/// The work of an async service: a future that gives the result.
pub type Work = Pin<Box<dyn Future<Output = Result<Reply, Error>>>>;

/// One call of an async service.
pub struct Call<I> {
    instance: Arc<I>,
    host: AsyncHost,
    arena: Arena,
}

impl<I> Call<I> {
    pub(crate) fn new(instance: Arc<I>, host: AsyncHost, arena: Arena) -> Self {
        Self { instance, host, arena }
    }

    /// The instance that `open` made.
    #[must_use]
    pub fn instance(&self) -> &I {
        &self.instance
    }

    /// Asks other modules: `call.host().ask(remote, args).await`.
    #[must_use]
    pub fn host(&self) -> &AsyncHost {
        &self.host
    }

    /// The arguments. They are a copy, so they live as long as the call.
    pub fn args(&self) -> Result<Args<'_>, Error> {
        self.arena.args()
    }
}

/// Polls the work, and turns a panic in it into a `PANICKED` error.
pub(crate) struct Guarded(pub(crate) Work);

impl Future for Guarded {
    type Output = Result<Reply, Error>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let work = &mut self.get_mut().0;
        match panic::catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(cx))) {
            Ok(Poll::Ready(result)) => Poll::Ready(result),
            Ok(Poll::Pending) => Poll::Pending,
            Err(payload) => Poll::Ready(Err(Error::panicked(payload.as_ref()))),
        }
    }
}
