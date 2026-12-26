//! Reading a flow of another module. The engine holds the flow; the numbers here
//! are the engine's.
//!
//! An ask that was started stays in the [`Flow`] until its block is taken. So a
//! `next` that is cancelled loses nothing: the next one waits for the same ask.
//! Only dropping the `Flow` closes it.

use std::mem::MaybeUninit;

use tokio::sync::oneshot;
use v2_abi::{Answer, Cell, FLOW_TAG, NOW, OK, Value};

use crate::arena::Arena;
use crate::args::Args;
use crate::ask;
use crate::error::Error;
use crate::host::Host;
use crate::module::Remote;
use crate::value::Val;

/// Items asked for at once when the reader says nothing else: all that a flow
/// can hold.
const MAX: usize = 256;
/// Blocks that may be ready at once before the thread gets a turn. Else a fast
/// flow would starve every other work of the instance.
const READY_IN_A_ROW: u32 = 32;

/// A flow service of another module, from [`Uses::reader`](crate::Uses::reader).
#[derive(Clone, Copy, Debug)]
pub struct Reader {
    pub(crate) host: Host,
    pub(crate) remote: Remote,
    pub(crate) next: Remote,
    pub(crate) close: Remote,
}

impl Reader {
    /// Opens the flow. Arguments that the other module refuses come out at the
    /// first [`Flow::next`].
    ///
    /// # Errors
    /// The module cannot open one more flow, or it is closing.
    pub async fn open(&self, args: Val) -> Result<Flow, Error> {
        let arena = Arena::new(&args).map_err(|_| Error::refused("too_long", "the arguments are too long"))?;
        // A flow opens at once, so no ask waits and no ticket is used.
        let Some(answer) = start_now(self.host, self.remote, arena.root()) else {
            return Err(Error::failed("no_flow", "the engine did not open the flow at once"));
        };
        if answer.status != OK {
            return Err(Error::from_answer(&answer));
        }
        let number = match answer.cell() {
            Value::List([tag, number]) => match (tag.get(), number.get()) {
                (Value::Text(FLOW_TAG), Value::Int(number)) => Some(number),
                _ => None,
            },
            _ => None,
        };
        let number = number.ok_or_else(|| {
            Error::failed("no_flow", "the service gave no flow. Use an Ask for a service that gives one value")
        })?;
        Ok(Flow {
            host: self.host,
            number,
            next: self.next,
            close: self.close,
            max: MAX,
            asked: None,
            over: false,
            failed: false,
            ready: 0,
        })
    }
}

/// Starts a call that answers at once; no ticket waits for it (0 is never one).
fn start_now(host: Host, remote: Remote, args: &Cell<'_>) -> Option<Answer> {
    let mut out = MaybeUninit::<Answer>::uninit();
    if host.start(remote, args, 0, out.as_mut_ptr()) == NOW {
        // SAFETY: the engine filled `out` for a `NOW` answer, which is ours now
        // and freed by its drop, on this thread. A NOW answer cannot be cancelled;
        // a panic or a close on the other side arrives as its status.
        return Some(unsafe { out.assume_init() });
    }
    host.cancel(0);
    None
}

/// Items of a flow, in order. They are read where the other module put them,
/// without a copy.
#[derive(Debug)]
pub struct Block {
    answer: Answer,
}

impl Block {
    /// The items, read with the typed helpers of [`Args`].
    #[must_use]
    pub fn items(&self) -> Args<'_> {
        Args::of(self.cells())
    }

    /// Owned copies of the items.
    pub fn values(&self) -> impl Iterator<Item = Val> + '_ {
        self.cells().iter().map(Val::from_cell)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.cells().len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cells().is_empty()
    }

    fn cells(&self) -> &[Cell<'_>] {
        match self.answer.cell() {
            Value::List([items, _]) => match items.get() {
                Value::List(items) => items,
                _ => &[],
            },
            _ => &[],
        }
    }

    fn ended(&self) -> Option<bool> {
        match self.answer.cell() {
            Value::List([_, ended]) => match ended.get() {
                Value::Bool(ended) => Some(ended),
                _ => None,
            },
            _ => None,
        }
    }
}

/// An open flow that this module reads. Dropping it closes it.
#[derive(Debug)]
pub struct Flow {
    host: Host,
    number: i64,
    next: Remote,
    close: Remote,
    max: usize,
    /// The ask that has no answer yet, with its ticket.
    asked: Option<(u64, oneshot::Receiver<Answer>)>,
    /// The flow ended, or another one reads it: nothing to close.
    over: bool,
    /// It failed: every later read says so, and never that all was well.
    failed: bool,
    ready: u32,
}

impl Flow {
    /// The most items in one block, 256 when not said.
    #[must_use]
    pub fn max(mut self, items: usize) -> Self {
        self.max = items.clamp(1, MAX);
        self
    }

    /// The next block: all the items that are ready, at least one. `None` is the
    /// end. It is safe to cancel this wait and call it again.
    ///
    /// # Errors
    /// The flow failed, after the items before the failure. It never ends as if
    /// all was well.
    pub async fn next(&mut self) -> Result<Option<Block>, Error> {
        if self.failed {
            return Err(Error::failed("flow_failed", "the flow failed before; it gives nothing more"));
        }
        if self.over {
            return Ok(None);
        }
        if self.asked.is_none() {
            if self.ready >= READY_IN_A_ROW {
                self.ready = 0;
                // Before the ask starts, so a cancel here loses nothing.
                tokio::task::yield_now().await;
            }
            let table = ask::current()?;
            // Both on the stack: an ask for a block copies nothing.
            let args = [Cell::int(self.number), Cell::int(self.max as i64)];
            let args = Cell::list(&args).unwrap_or(Cell::NULL);
            let (ticket, receiver) = table.wait_for();
            let mut out = MaybeUninit::<Answer>::uninit();
            if self.host.start(self.next, &args, ticket, out.as_mut_ptr()) == NOW {
                table.forget(ticket);
                self.ready += 1;
                // SAFETY: the engine filled `out` for a `NOW` answer, which is ours
                // now, on the instance thread; the block or its drop frees it. No
                // `done` follows, so the forgotten ticket is never used, and a cancel
                // or close of this work finds nothing open for it.
                return self.accept(unsafe { out.assume_init() });
            }
            self.asked = Some((ticket, receiver));
        }
        let Some((_, receiver)) = &mut self.asked else {
            return Err(Error::failed("no_answer", "the other module did not answer"));
        };
        // The receiver stays in the flow until it has given the answer.
        let answered = receiver.await;
        self.asked = None;
        self.ready = 0;
        match answered {
            Ok(answer) => self.accept(answer),
            Err(_) => {
                // Still open at the engine, so dropping the flow closes it.
                Err(Error::failed("no_answer", "the other module did not answer"))
            }
        }
    }

    fn accept(&mut self, answer: Answer) -> Result<Option<Block>, Error> {
        if answer.status != OK {
            // Not `over`: after a cancelled ask the engine still has the flow, and
            // the drop closes it. For one that is gone the close does nothing.
            self.failed = true;
            return Err(Error::from_answer(&answer));
        }
        let block = Block { answer };
        let Some(ended) = block.ended() else {
            return Err(Error::failed("no_block", "the flow answered something that is no block"));
        };
        self.over = ended;
        Ok((!ended || !block.is_empty()).then_some(block))
    }

    /// The number, when this flow can be handed on: nothing of it is on the way.
    pub(crate) fn to_give(&self) -> Result<i64, Error> {
        if self.asked.is_some() {
            return Err(Error::failed("asked", "read the block that was asked for before the flow is handed on"));
        }
        if self.over || self.failed {
            return Err(Error::failed("over", "a flow that has ended cannot be handed on"));
        }
        Ok(self.number)
    }

    /// Drops the flow without telling the engine.
    pub(crate) fn forget(mut self) {
        self.over = true;
    }
}

impl Drop for Flow {
    fn drop(&mut self) {
        if let Some((ticket, receiver)) = self.asked.take() {
            drop(receiver);
            // On another thread the entry stays until the answer comes and finds nobody.
            if let Ok(table) = ask::current() {
                table.forget(ticket);
            }
        }
        if self.over {
            return;
        }
        let args = [Cell::int(self.number)];
        let args = Cell::list(&args).unwrap_or(Cell::NULL);
        drop(start_now(self.host, self.close, &args));
    }
}
