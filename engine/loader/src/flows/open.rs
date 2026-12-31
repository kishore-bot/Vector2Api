//! A new flow: from the start of a flow service, or from the answer of a call
//! whose caller expects one. A refusal is an answer, so its status reaches the
//! one who asked.

use std::ptr;
use std::sync::Arc;
use std::time::Instant;

use v2_abi::{Answer, Cell, FAILED, FLOW_TAG, GIVEN_TAG, NOW, OK, REFUSED, Value};

use super::{By, Entry, sweep, table::Place};
use crate::answer::failure;
use crate::host::Core;
use crate::instance::Started;
use crate::owned::{Owned, cell_answer};
use crate::registry::Registry;
use crate::route::{route, route_flow};
use crate::waiter::Pending;

fn unavailable() -> Answer {
    failure(REFUSED, "E_UNAVAILABLE", "too many flows are open, try again later")
}

fn faulty(message: &str) -> Answer {
    failure(FAILED, "flow", message)
}

/// Keeps a flow of the module under a number of the engine.
fn keep(
    registry: &Arc<Registry>,
    source: u32,
    provider: usize,
    number: i64,
    by: By,
    tenant: Option<&Arc<str>>,
    place: Place,
) -> Result<u64, Answer> {
    let entry = Entry {
        source,
        provider: provider as u32,
        number,
        by,
        tenant: tenant.cloned(),
        asking: false,
        live: false,
        used: Instant::now(),
        _place: place,
    };
    sweep::watch(registry);
    registry.flows.table().insert(entry).map_err(|_| unavailable())
}

/// Starts the flow service `target` for `by`.
pub(super) fn open(
    registry: &Arc<Registry>,
    target: u32,
    args: &Cell<'_>,
    by: By,
    tenant: Option<&Arc<str>>,
) -> Result<u64, Answer> {
    let Some((provider, core, instance, service)) = route_flow(registry, target) else {
        return Err(faulty("no open module gives this flow"));
    };
    // Said before the start: a service of one value would run for nothing.
    if !service.flow {
        return Err(faulty("this service is not a flow. Call it instead"));
    }
    // Reserved before the module starts anything, and given back by its drop.
    let counts = &registry.flows.counts[service.provider];
    let place = Place::take(counts).ok_or_else(unavailable)?;
    let ticket = core.insert_over(Pending::Abandoned);
    let mut out = Answer::EMPTY;
    // SAFETY: `args` is borrowed for the call and the module copies what it
    // keeps. `out` is ours, written only for NOW, and freed by its drop or by who
    // gets it as the error. Any thread may call, no lock is held, and the
    // instance is not freed while the set lives. A panic of the module comes back
    // as an answer. The start cannot be cancelled: it answers at once.
    let status = unsafe { (provider.module.start)(instance, service.service, ptr::from_ref(args), ticket, &raw mut out) };
    if status != NOW {
        // The ticket stays abandoned, so the answer that comes is dropped.
        // SAFETY: the same instance, on the same thread, with the ticket that
        // was just started. The module still answers it once, also during its
        // close; the abandoned ticket frees that answer.
        unsafe { (provider.module.cancel)(instance, ticket) };
        return Err(faulty("a flow service must answer at once. Update the module."));
    }
    drop(core.remove(ticket));
    if out.status != OK {
        return Err(out);
    }
    let Some((FLOW_TAG, number)) = tagged(out.cell()) else {
        return Err(faulty("the flow service gave no flow"));
    };
    match keep(registry, target, service.provider, number, by, tenant, place) {
        Ok(ours) => Ok(ours),
        Err(refusal) => {
            super::next::tell_closed(registry, target, number);
            Err(refusal)
        }
    }
}

/// Takes the flow that the answer of the call `target` holds, for the engine.
/// A flow that is new stays owned by the answer too, which closes it when freed.
pub(super) fn adopt(
    registry: &Arc<Registry>,
    target: u32,
    answer: &Answer,
    tenant: Option<&Arc<str>>,
) -> Result<u64, Answer> {
    let Some((_, _, _, service)) = route(registry, target) else {
        return Err(faulty("no open module gives this service"));
    };
    let provider = service.provider;
    match last(answer) {
        Some((FLOW_TAG, number)) => {
            let place = Place::take(&registry.flows.counts[provider]).ok_or_else(unavailable)?;
            keep(registry, target, provider, number, By::Engine, tenant, place)
        }
        Some((GIVEN_TAG, number)) => {
            // A number of the engine, so a bit pattern.
            let number = number as u64;
            let from = By::Module(provider as u32);
            let table = registry.flows.table();
            if table.give(number, from, By::Engine, tenant, Instant::now()) {
                Ok(number)
            } else {
                Err(faulty("the module handed on a flow that is not its own to give"))
            }
        }
        _ => Err(faulty("the answer holds no flow")),
    }
}

/// `[tag, number]`.
fn tagged(value: Value<'_>) -> Option<(&str, i64)> {
    let Value::List([tag, number]) = value else {
        return None;
    };
    match (tag.get(), number.get()) {
        (Value::Text(tag), Value::Int(number)) => Some((tag, number)),
        _ => None,
    }
}

/// The flow at the end of the list that an answer is.
pub(super) fn last(answer: &Answer) -> Option<(&str, i64)> {
    if answer.status != OK {
        return None;
    }
    let Value::List(items) = answer.cell() else {
        return None;
    };
    tagged(items.last()?.get())
}

/// A module asks a flow service of another one.
pub(crate) fn ask_open(asker: &Core, target: u32, args: *const Cell<'_>) -> Started {
    // SAFETY: the arguments belong to the asking module, valid until its `start`
    // returns, on the thread that runs this. Nothing of them is kept here, so a
    // cancel or close of the asker later touches nothing.
    let Some(args) = (unsafe { args.as_ref() }) else {
        return Started::Now(failure(FAILED, "args", "a module asked with no arguments"), None);
    };
    let by = By::Module(asker.index());
    let answer = match open(&asker.registry, target, args, by, None) {
        Ok(number) => {
            let value = vec![Owned::Text(FLOW_TAG.into()), Owned::Int(number as i64)];
            cell_answer(OK, Owned::List(value))
        }
        Err(refusal) => refusal,
    };
    Started::Now(answer, None)
}
