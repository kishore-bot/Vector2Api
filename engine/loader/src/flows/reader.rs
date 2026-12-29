//! The reader of the engine: a flow as blocks of items, without tokio. Dropping
//! it closes the flow. A read that is cancelled loses nothing: the ask goes on,
//! and its block is kept for the next read.

use std::fmt;
use std::future::poll_fn;
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};
use std::time::Instant;

use v2_abi::{Answer, Cell, FAILED, Value};

use super::next::{Asked, To, begin, send};
use super::{By, open};
use crate::answer::{CallError, Kind, failure, into_result};
use crate::handles::close as close_handle;
use crate::set::Set;
use crate::waiter::Completion;

/// Items of a flow, in order, where the module put them.
pub struct Block {
    answer: Answer,
}

impl Block {
    #[must_use]
    pub fn items(&self) -> &[Cell<'_>] {
        match self.answer.cell() {
            Value::List([items, _]) => match items.get() {
                Value::List(items) => items,
                _ => &[],
            },
            _ => &[],
        }
    }

    /// Whether this is the last block.
    #[must_use]
    pub fn ended(&self) -> bool {
        matches!(self.answer.cell(), Value::List([_, ended]) if matches!(ended.get(), Value::Bool(true)))
    }
}

impl fmt::Debug for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Block").field("items", &self.items().len()).field("ended", &self.ended()).finish()
    }
}

/// Whether the answer of a call ends with a flow, which [`Set::flow_in`] takes.
#[must_use]
pub fn holds_flow(answer: &Answer) -> bool {
    matches!(open::last(answer), Some((v2_abi::FLOW_TAG | v2_abi::GIVEN_TAG, _)))
}

/// One flow that the engine reads.
pub struct FlowReader {
    /// Weak, so an open stream never keeps a closing set open.
    set: Weak<Set>,
    number: u64,
    /// Where a block that comes later is put; used again for every ask.
    slot: Arc<Completion>,
    asking: bool,
    over: bool,
    /// It failed: every later read says so, and never that all was well.
    failed: bool,
    tenant: Option<Arc<str>>,
    /// The handle of the request that opened the flow.
    handle: Option<u64>,
    /// The answer that held the flow. It owns the flow in the module.
    answer: Option<Answer>,
}

impl Set {
    /// Opens the flow service `target` for the engine. A module opens a flow at
    /// once, so wrong arguments come out at the first read.
    ///
    /// # Errors
    /// The service gives no flow, the limits of open flows are reached
    /// (`E_UNAVAILABLE`), or the module refuses.
    pub fn open_flow(
        self: &Arc<Self>,
        target: u32,
        args: &Cell<'_>,
        tenant: Option<&str>,
    ) -> Result<FlowReader, CallError> {
        let tenant: Option<Arc<str>> = tenant.map(Arc::from);
        let opened = open::open(&self.registry, target, args, By::Engine, tenant.as_ref());
        self.reader(opened, tenant, None)
    }

    /// Takes the flow that ends the answer of the call `target`, such as the body
    /// of a web answer. The answer stays in the reader ([`FlowReader::answer`]).
    ///
    /// # Errors
    /// The answer holds no flow of that module, or too many flows are open. The
    /// answer is dropped then, which closes a flow it owned.
    pub fn flow_in(
        self: &Arc<Self>,
        target: u32,
        answer: Answer,
        tenant: Option<&str>,
    ) -> Result<FlowReader, CallError> {
        let tenant: Option<Arc<str>> = tenant.map(Arc::from);
        let opened = open::adopt(&self.registry, target, &answer, tenant.as_ref());
        self.reader(opened, tenant, Some(answer))
    }

    fn reader(
        self: &Arc<Self>,
        opened: Result<u64, Answer>,
        tenant: Option<Arc<str>>,
        answer: Option<Answer>,
    ) -> Result<FlowReader, CallError> {
        match opened {
            Ok(number) => Ok(FlowReader {
                set: Arc::downgrade(self),
                number,
                slot: Completion::new(),
                asking: false,
                over: false,
                failed: false,
                tenant,
                handle: None,
                answer,
            }),
            Err(refusal) => Err(refused(refusal)),
        }
    }
}

fn refused(answer: Answer) -> CallError {
    match into_result(answer) {
        Err(error) => error,
        Ok(_) => CallError { kind: Kind::Failed, code: "flow".into(), message: "the flow did not open".into(), fields: Vec::new() },
    }
}

impl FlowReader {
    /// The next block with all the items that are ready, `max` at most (256 is
    /// the most). `None` is the end.
    ///
    /// # Errors
    /// The flow failed, after the items before the failure; or its module has
    /// closed. It never ends as if all was well.
    pub fn poll_block(&mut self, cx: &mut Context<'_>, max: usize) -> Poll<Result<Option<Block>, CallError>> {
        if self.failed {
            let error = failure(FAILED, "flow-failed", "the flow failed before; it gives nothing more");
            return Poll::Ready(Err(refused(error)));
        }
        if self.over {
            return Poll::Ready(Ok(None));
        }
        if !self.asking {
            match self.ask(max) {
                Some(answer) => return Poll::Ready(self.accept(answer)),
                None => self.asking = true,
            }
        }
        match self.slot.poll(cx.waker()) {
            Some(answer) => {
                self.asking = false;
                Poll::Ready(self.accept(answer))
            }
            None => Poll::Pending,
        }
    }

    /// [`FlowReader::poll_block`] as a future. Dropping it loses nothing.
    ///
    /// # Errors
    /// As for `poll_block`.
    pub async fn next_block(&mut self, max: usize) -> Result<Option<Block>, CallError> {
        poll_fn(|cx| self.poll_block(cx, max)).await
    }

    /// Starts an ask. `Some` when the answer is there at once.
    fn ask(&self, max: usize) -> Option<Answer> {
        let Some(set) = self.set.upgrade() else {
            return Some(failure(FAILED, "closed", "the modules have closed, so the flow has stopped"));
        };
        let flow = match begin(&set.registry, self.number, By::Engine) {
            Ok(flow) => flow,
            Err(refusal) => return Some(refusal),
        };
        let max = i64::try_from(max).unwrap_or(i64::MAX);
        match send(&set.registry, self.number, flow, max, To::Engine(self.slot.clone())) {
            Asked::Now(answer) => Some(answer),
            Asked::Later(_) => None,
        }
    }

    fn accept(&mut self, answer: Answer) -> Result<Option<Block>, CallError> {
        let answer = match into_result(answer) {
            Ok(answer) => answer,
            Err(error) => {
                // Not `over`: after a cancelled ask the table still has the flow, and
                // the drop closes it. For one that is gone the close does nothing.
                self.failed = true;
                self.let_go();
                return Err(error);
            }
        };
        let block = Block { answer };
        if block.ended() {
            self.finish();
            return Ok((!block.items().is_empty()).then_some(block));
        }
        Ok(Some(block))
    }

    /// The flow is over: nothing to close, and the caller is let go.
    fn finish(&mut self) {
        self.over = true;
        self.let_go();
    }

    fn let_go(&mut self) {
        if let Some(handle) = self.handle.take() {
            close_handle(handle);
        }
    }

    /// A live client is attached: the flow is not closed for being quiet.
    pub fn set_live(&self, live: bool) {
        if let Some(set) = self.set.upgrade()
            && let Some(table) = set.registry.flows.table.get()
        {
            table.set_live(self.number, live, Instant::now());
        }
    }

    /// Keeps the handle of the request that opened the flow, and ends it when the
    /// flow is over or closed, as for any stream.
    pub fn hold_handle(&mut self, handle: u64) {
        if self.over || self.failed {
            close_handle(handle);
        } else if let Some(old) = self.handle.replace(handle) {
            close_handle(old);
        }
    }

    #[must_use]
    pub fn tenant(&self) -> Option<&str> {
        self.tenant.as_deref()
    }

    /// The answer that held the flow, for the values in front of it.
    #[must_use]
    pub fn answer(&self) -> Option<&Answer> {
        self.answer.as_ref()
    }
}

impl Drop for FlowReader {
    fn drop(&mut self) {
        if !self.over
            && let Some(set) = self.set.upgrade()
        {
            super::next::close(&set.registry, self.number, By::Engine);
        }
        self.let_go();
    }
}

impl fmt::Debug for FlowReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FlowReader").field("over", &self.over).finish_non_exhaustive()
    }
}
