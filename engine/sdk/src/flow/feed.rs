//! A flow inside the answer of a call: the body of a web answer. The answer owns
//! it, so freeing the answer closes it, whatever became of the call.

use std::ffi::c_void;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use v2_abi::{Answer, Cell, FLOW_TAG, GIVEN_TAG, OK, shape};

use super::{Flow, Out, pipe};
use crate::arena::Arena;
use crate::call::Work;
use crate::error::Error;
use crate::local::Local;
use crate::module::Module;
use crate::reply::Reply;
use crate::value::Val;
use crate::worker::{Cmd, Inbox};

/// Makes the work of a new flow.
type Body = Box<dyn FnOnce(Out) -> Work + Send>;

enum Source {
    New(Body),
    /// A flow that this module reads, handed on to its caller.
    Given(Flow),
}

/// The values of an answer and the flow that follows them. Made by
/// [`Reply::with_flow`] and [`Reply::giving`].
pub struct Feed {
    head: Vec<Val>,
    buffer: usize,
    source: Source,
}

impl fmt::Debug for Feed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Feed").field("head", &self.head).finish_non_exhaustive()
    }
}

/// Two feeds are never equal: the work of a flow cannot be compared.
impl PartialEq for Feed {
    fn eq(&self, _: &Self) -> bool {
        false
    }
}

impl Reply {
    /// The list `[head.., flow]`, where `run` gives the items of the flow as the
    /// work of a [`Service::flow`](crate::Service::flow) does. For the body of a
    /// web answer: `Reply::with_flow(vec![status, headers], |mut out| ..)`.
    #[must_use]
    pub fn with_flow(head: Vec<Val>, run: impl FnOnce(Out) -> Work + Send + 'static) -> Self {
        Self::Flow(Feed { head, buffer: 8, source: Source::New(Box::new(run)) })
    }

    /// The list `[head.., flow]`, where `flow` is one that this module reads. Its
    /// caller reads it from now on, without the module for each item. A flow with
    /// a read that was cancelled and not finished cannot be handed on: read its
    /// block first.
    #[must_use]
    pub fn giving(head: Vec<Val>, flow: Flow) -> Self {
        Self::Flow(Feed { head, buffer: 8, source: Source::Given(flow) })
    }

    /// How many items of the flow of [`Reply::with_flow`] may wait for the
    /// reader, 8 when not said.
    #[must_use]
    pub fn buffer(self, items: usize) -> Self {
        match self {
            Self::Flow(mut feed) => {
                feed.buffer = items;
                Self::Flow(feed)
            }
            other => other,
        }
    }
}

/// What the answer of a flow lets go of when it is freed. It never calls the
/// host: the table of the engine may be gone by then.
enum Held {
    Own { inbox: Arc<Inbox>, number: u64 },
    Given { inbox: Arc<Inbox>, flow: Option<Flow> },
}

impl Drop for Held {
    fn drop(&mut self) {
        match self {
            Self::Own { inbox, number } => inbox.close_flow(*number),
            Self::Given { inbox, flow } => {
                let Some(flow) = flow.take() else {
                    return;
                };
                if let Err(Cmd::Release(flow)) = inbox.push(Cmd::Release(flow)) {
                    // The module has closed, and the engine has closed its flows.
                    flow.forget();
                }
            }
        }
    }
}

struct Holding {
    arena: Arena,
    _held: Held,
}

/// The answer `head` plus `[tag, number]`, which owns `held`.
fn answer(mut head: Vec<Val>, tag: &str, number: i64, held: Held) -> Answer {
    head.push(Val::list([Val::from(tag), Val::Int(number)]));
    let Ok(arena) = Arena::new(&Val::List(head)) else {
        return Error::failed("too_long", "the answer is too long").into_answer();
    };
    let raw = Box::into_raw(Box::new(Holding { arena, _held: held }));
    // SAFETY: `raw` is the box above, alive until `free_holding`.
    let root = unsafe { (*raw).arena.root() };
    let root: *const Cell<'_> = root;
    // SAFETY: the root and what it points to stay in the block of the arena until
    // the box is dropped. The answer calls `free_holding` once, on any thread,
    // also when the call was cancelled or the caller did not expect a flow.
    unsafe { Answer::from_parts(OK, shape::CELL, root.cast(), 1, raw.cast(), free_holding) }
}

unsafe extern "C" fn free_holding(owner: *mut c_void) {
    // SAFETY: `answer` made the owner with `Box::into_raw`; it is freed once, on
    // any thread, also after a cancel or after the module closed. Then the queue
    // is stopped and the flow has ended already, so the drop only frees memory.
    drop(unsafe { Box::from_raw(owner.cast::<Holding>()) });
}

impl<M: Module> Local<M> {
    /// Makes the answer of a call that gives a flow, and starts that flow.
    pub(crate) fn feed(self: &Rc<Self>, feed: Feed) -> Answer {
        let Feed { head, buffer, source } = feed;
        match source {
            Source::New(run) => {
                let (sender, reader) = pipe(buffer);
                let Some(number) = self.inbox.flows.insert(reader) else {
                    let busy = Error::refused("E_UNAVAILABLE", "too many flows are open, try again later");
                    return busy.into_answer();
                };
                self.run_flow(number, sender, run);
                let held = Held::Own { inbox: Arc::clone(&self.inbox), number };
                answer(head, FLOW_TAG, number as i64, held)
            }
            Source::Given(flow) => match flow.to_give() {
                Ok(number) => {
                    let held = Held::Given { inbox: Arc::clone(&self.inbox), flow: Some(flow) };
                    answer(head, GIVEN_TAG, number, held)
                }
                Err(error) => error.into_answer(),
            },
        }
    }
}
