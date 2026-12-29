//! What an async service gets: its instance, the host to ask other modules, and its
//! arguments. Its work is polled on the thread of the instance.

use std::cell::Cell;
use std::future::Future;
use std::panic::{self, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use crate::ask::AsyncHost;
use crate::args::Args;
use crate::arena::Arena;
use crate::error::Error;
use crate::host::Level;
use crate::reply::Reply;
use crate::stop;
use crate::value::Val;

/// The most background tasks of one instance that run at once.
const BACKGROUND: usize = 64;

thread_local! {
    /// The background tasks that run on the thread of this instance.
    static RUNNING: Cell<usize> = const { Cell::new(0) };
}

/// Gives the place of a background task back, also when it is stopped.
struct Place;

impl Drop for Place {
    fn drop(&mut self) {
        RUNNING.set(RUNNING.get().saturating_sub(1));
    }
}

/// Starts `work` on the `LocalSet` of this thread, when there is room.
fn start_background(work: impl Future<Output = ()> + 'static) -> Result<(), Error> {
    if RUNNING.get() >= BACKGROUND {
        return Err(Error::failed("too_many", "too many background tasks in this module"));
    }
    RUNNING.set(RUNNING.get() + 1);
    let place = Place;
    tokio::task::spawn_local(stop::Tracked::new(async move {
        let _place = place;
        work.await;
    }));
    Ok(())
}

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

    /// Runs `work` beside the calls, on the thread of the instance. It lives on
    /// after this call is answered and ends when the module closes. To ask other
    /// modules from it, move a clone of `host()` into it.
    ///
    /// # Errors
    /// 64 background tasks run already.
    pub fn background(&self, work: impl Future<Output = ()> + 'static) -> Result<(), Error> {
        let host = self.host.engine();
        start_background(async move {
            let guarded = Guarded(Box::pin(async move {
                work.await;
                Ok(Reply::Value(Val::Null))
            }));
            // A task that ends without a word, such as one that renews keys, would
            // leave no trace.
            if guarded.await.is_err() {
                host.log(Level::Error, "a background task of this module panicked and has ended");
            }
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_tasks_are_bounded_and_give_their_places_back() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let tasks = tokio::task::LocalSet::new();
        tasks.block_on(&runtime, async {
            for _ in 0..BACKGROUND {
                start_background(std::future::pending()).expect("room");
            }
            assert!(start_background(async {}).is_err());
        });
        // Dropping the set is what the close of a module does.
        drop(tasks);
        assert_eq!(RUNNING.get(), 0);
    }
}
