//! One ask for the items of a flow, and the close of a flow. No lock is held
//! while a module is called or an answer is passed on.

use std::ptr;
use std::sync::Arc;
use std::time::Instant;

use v2_abi::{Answer, CANCELLED, Cell, DoneFn, FAILED, FLOW_CLOSE, FLOW_NEXT, NOW, OK, REFUSED, Value};

use super::table::Denied;
use super::{By, Entry};
use crate::answer::failure;
use crate::doors::OPEN;
use crate::host::{Core, forward};
use crate::instance::Started;
use crate::registry::Registry;
use crate::route::route_flow;
use crate::waiter::{Completion, Pending, SendPtr};

/// The most items of one block.
const MAX_ITEMS: i64 = 256;

/// Where the answer of an ask goes.
pub(crate) enum To {
    /// A reader of the engine.
    Engine(Arc<Completion>),
    /// A module, as for any ask of it: its `done`, its ticket, and its `Core`.
    Module { to: SendPtr, done: DoneFn, ticket: u64, asker: SendPtr },
}

impl To {
    pub(crate) fn deliver(self, answer: Answer) {
        match self {
            Self::Engine(completion) => completion.fulfil(answer),
            Self::Module { to, done, ticket, asker } => forward(to, done, ticket, asker, answer),
        }
    }
}

pub(super) enum Asked {
    Now(Answer),
    /// The answer goes to [`To`], and the module has this ticket.
    Later(u64),
}

fn no_flow() -> Answer {
    failure(REFUSED, "E_NOT_FOUND", "no such flow: it has ended, failed or was closed")
}

/// Marks the ask in the table, which also checks the owner.
pub(super) fn begin(registry: &Registry, number: u64, by: By) -> Result<(u32, i64), Answer> {
    let table = registry.flows.table.get().ok_or_else(no_flow)?;
    table.begin(number, by, Instant::now()).map_err(|denied| match denied {
        Denied::Unknown => no_flow(),
        Denied::Busy => failure(REFUSED, "E_CONFLICT", "this flow is asked already: one ask at a time"),
    })
}

/// Asks the module, after [`begin`].
pub(super) fn send(registry: &Arc<Registry>, number: u64, (source, own): (u32, i64), max: i64, to: To) -> Asked {
    if source == OPEN {
        return super::engine::send(registry, number, own, max.clamp(1, MAX_ITEMS), to);
    }
    let Some((provider, core, instance, _)) = route_flow(registry, source) else {
        settle(registry, number, &no_flow());
        return Asked::Now(no_flow());
    };
    let ticket = core.insert_over(Pending::Next { flow: number, to });
    // Both on the stack: an ask for a block copies nothing.
    let args = [Cell::int(own), Cell::int(max.clamp(1, MAX_ITEMS))];
    let args = Cell::list(&args).unwrap_or(Cell::NULL);
    let mut out = Answer::EMPTY;
    // SAFETY: `args` is on this stack and only borrowed; the module copies what
    // it keeps. `out` is ours, written only for NOW, and freed by its drop. Any
    // thread may call, no lock is held, and the instance is not freed while the
    // set lives. A LATER answer comes exactly once through `done` of this core,
    // also after a cancel, a panic or the close of the module; the ticket above
    // waits for it.
    let status = unsafe { (provider.module.start)(instance, FLOW_NEXT, ptr::from_ref(&args), ticket, &raw mut out) };
    if status != NOW {
        return Asked::Later(ticket);
    }
    drop(core.remove(ticket));
    settle(registry, number, &out);
    Asked::Now(out)
}

/// Records what an answer says about its flow: more may come, or it is over.
pub(crate) fn settle(registry: &Registry, number: u64, answer: &Answer) {
    let Some(table) = registry.flows.table.get() else {
        return;
    };
    let over = match answer.status {
        // A block is `[items, ended]`. Anything else breaks the flow.
        OK => match answer.cell() {
            Value::List([_, ended]) => !matches!(ended.get(), Value::Bool(false)),
            _ => true,
        },
        // The ask was cancelled, or the module closes: the flow is not at its end.
        CANCELLED => false,
        _ => true,
    };
    drop(table.end(number, over, Instant::now()));
}

/// Tells the module that gives the flow to end it.
pub(super) fn tell_closed(registry: &Registry, source: u32, own: i64) {
    if source == OPEN {
        return registry.flows.engine.close(own);
    }
    let Some((provider, core, instance, _)) = route_flow(registry, source) else {
        return;
    };
    let ticket = core.insert_over(Pending::Abandoned);
    let args = [Cell::int(own)];
    let args = Cell::list(&args).unwrap_or(Cell::NULL);
    let mut out = Answer::EMPTY;
    // SAFETY: `args` is borrowed for the call, `out` is ours. Any thread may
    // call, no lock is held, and the instance is not freed while the set lives.
    // A panic of the module comes back as an answer. An answer that comes later,
    // also during its close, finds the abandoned ticket and is dropped there,
    // which frees it.
    let status = unsafe { (provider.module.start)(instance, FLOW_CLOSE, ptr::from_ref(&args), ticket, &raw mut out) };
    if status == NOW {
        drop(core.remove(ticket));
    }
}

fn tell(registry: &Registry, entries: Vec<Entry>) {
    for entry in entries {
        tell_closed(registry, entry.source, entry.number);
    }
}

/// Closes the flow of this owner. Another number, or closed already: nothing.
pub(crate) fn close(registry: &Registry, number: u64, by: By) {
    let entry = registry.flows.table.get().and_then(|table| table.take(number, by));
    if let Some(entry) = entry {
        tell_closed(registry, entry.source, entry.number);
    }
}

/// A module has closed: the flows it read are closed at their modules, and the
/// flows it gave are gone (it ended them itself).
pub(crate) fn end_module(registry: &Registry, provider: u32) {
    let Some(table) = registry.flows.table.get() else {
        return;
    };
    drop(table.take_where(|entry| entry.provider == provider));
    tell(registry, table.take_where(|entry| entry.by == By::Module(provider)));
}

/// The numbers of `engine.flow_next/1` and `engine.flow_close/1`.
fn numbers(args: *const Cell<'_>, count: usize) -> Option<(u64, i64)> {
    // SAFETY: the arguments belong to the asking module, which keeps them valid
    // until its `start` returns, on the thread that runs this. Only numbers are
    // copied out, so a later cancel or close of it touches nothing here.
    let Value::List(items) = unsafe { args.as_ref() }?.get() else {
        return None;
    };
    if items.len() != count {
        return None;
    }
    // A number of the engine is a bit pattern: the top bit may be set.
    let Value::Int(number) = items[0].get() else {
        return None;
    };
    let max = match items.get(1).map(Cell::get) {
        Some(Value::Int(max)) => max,
        _ => 0,
    };
    Some((number as u64, max))
}

/// `engine.flow_next/1` of a module: `[number, max]`.
pub(crate) fn ask_next(asker: &Core, ticket: u64, args: *const Cell<'_>) -> Started {
    let Some((number, max)) = numbers(args, 2) else {
        return Started::Now(failure(FAILED, "args", "engine.flow_next takes [number, max]"), None);
    };
    let Some(owner) = asker.owner_wait() else {
        return Started::Now(failure(FAILED, "not-open", "a flow is read after open returns"), None);
    };
    let registry = &asker.registry;
    let flow = match begin(registry, number, By::Module(asker.index())) {
        Ok(flow) => flow,
        Err(refusal) => return Started::Now(refusal, None),
    };
    let to = To::Module {
        to: owner.instance,
        done: owner.done,
        ticket,
        asker: SendPtr(ptr::from_ref(asker).cast_mut().cast()),
    };
    // As for any ask: counted and linked before the answer can come.
    asker.asks_begin();
    asker.link_begin(ticket, flow.0, None);
    match send(registry, number, flow, max, to) {
        Asked::Now(answer) => {
            asker.link_end(ticket);
            asker.asks_end();
            Started::Now(answer, None)
        }
        Asked::Later(target_ticket) => {
            asker.link_set(ticket, target_ticket);
            Started::Later(target_ticket)
        }
    }
}

/// `engine.flow_close/1` of a module: `[number]`.
pub(crate) fn ask_close(asker: &Core, args: *const Cell<'_>) -> Started {
    if let Some((number, _)) = numbers(args, 1) {
        close(&asker.registry, number, By::Module(asker.index()));
    }
    Started::Now(Answer::EMPTY, None)
}
