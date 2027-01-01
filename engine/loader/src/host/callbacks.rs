//! What a module calls through its host table: answer, log, find, ask, cancel.
//! A panic of the engine stays on this side.

use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;

use v2_abi::{Answer, Cell, Done, FAILED, LATER, NOT_FOUND, NOW, Text, level};

use super::Core;
use super::table::Table;
use crate::answer::{CallError, Kind, failure};
use crate::doors;
use crate::flows;
use crate::instance::Started;
use crate::registry::FLOW_BASE;
use crate::route::{route_flow, route_forward};

/// Runs a callback of the host table. A panic of the engine becomes `fallback`
/// and a log line, never an unwind across C.
fn guarded<R>(core: &Core, fallback: R, body: impl FnOnce() -> R) -> R {
    match panic::catch_unwind(AssertUnwindSafe(body)) {
        Ok(value) => value,
        Err(_) => {
            core.log(level::ERROR, "the engine failed inside a call from the module; it was refused");
            fallback
        }
    }
}

/// Reads a text of a module. Broken UTF-8 gives `None`, so it never becomes bytes.
///
/// # Safety
/// The text is valid for the call.
unsafe fn text_of<'a>(text: Text) -> Option<&'a str> {
    // SAFETY: promised by the caller.
    unsafe { text.get() }
}

pub(super) unsafe extern "C" fn done(this: *mut c_void, items: *mut Done, len: usize) {
    if items.is_null() || len == 0 {
        return;
    }
    // SAFETY: the sender promises `len` items at `items`, and gives them away.
    let batch: Vec<Done> = (0..len).map(|at| unsafe { ptr::read(items.add(at)) }).collect();
    // SAFETY: `this` is a table. Nobody waits for a freed instance: the answers are dropped.
    let Some(inside) = (unsafe { Table::enter(this) }) else {
        return;
    };
    let core = inside.core();
    guarded(core, (), || core.receive(batch));
}

pub(super) unsafe extern "C" fn log(this: *mut c_void, level: u32, message: Text) {
    // SAFETY: `this` is a table.
    let Some(inside) = (unsafe { Table::enter(this) }) else {
        return;
    };
    let core = inside.core();
    guarded(core, (), || {
        // SAFETY: the text is valid for this call.
        let text = unsafe { text_of(message) }.unwrap_or("(text that is not UTF-8)");
        core.log(level, text);
    });
}

pub(super) unsafe extern "C" fn find(this: *mut c_void, service: Text, entry: Text) -> u32 {
    // SAFETY: `this` is a table.
    let Some(inside) = (unsafe { Table::enter(this) }) else {
        return NOT_FOUND;
    };
    let core = inside.core();
    guarded(core, NOT_FOUND, || {
        // SAFETY: the texts are valid for this call.
        let (Some(service), Some(entry)) = (unsafe { text_of(service) }, unsafe { text_of(entry) }) else {
            core.log(level::ERROR, "asked for a service with a text that is not UTF-8");
            return NOT_FOUND;
        };
        // The engine's own services need no module; an entry name does not apply to them.
        if let Some(number) = doors::number_of(service) {
            if number == doors::OPEN {
                core.log(level::ERROR, &flow_by_name(service));
                return NOT_FOUND;
            }
            return number;
        }
        let found = core.registry.find(service, entry);
        if let Some(problem) = core.registry.take_error_of(core.index as usize) {
            core.log(level::ERROR, &problem);
        }
        // A flow is read only through `uses`: there the SDK closes it with the
        // work that opened it. A plain ask would leave it open and unread.
        if (FLOW_BASE..doors::BASE).contains(&found) {
            core.log(level::ERROR, &flow_by_name(service));
            return NOT_FOUND;
        }
        found
    })
}

fn flow_by_name(service: &str) -> String {
    format!("{service} gives a flow. Name it in `uses` of module.toml and read it as a flow")
}

/// The ask of a module for another one: counts it, and starts the service.
fn ask(asker: &Core, target: u32, ticket: u64, args: *const Cell<'_>) -> Result<Started, CallError> {
    // One compare for a normal call: flows and the engine are numbered above.
    if target >= FLOW_BASE {
        if target < doors::BASE {
            return Ok(flows::ask_open(asker, target, args));
        }
        return match target {
            doors::FLOW_NEXT => Ok(flows::ask_next(asker, ticket, args)),
            doors::FLOW_CLOSE => Ok(flows::ask_close(asker, args)),
            doors::OPEN => Ok(flows::ask_engine(asker, args)),
            _ => doors::ask(asker, target, ticket, args),
        };
    }
    let Some(owner) = asker.owner_wait() else {
        return Err(CallError {
            kind: Kind::Failed,
            code: "not-open".into(),
            message: format!("{} asks before it is open. Ask after open returns.", asker.name()),
            fields: Vec::new(),
        });
    };
    asker.asks_begin();
    asker.link_begin(ticket, target, None);
    match route_forward(&asker.registry, target, owner, ticket, args, asker) {
        Ok(Started::Later(target_ticket)) => {
            asker.link_set(ticket, target_ticket);
            Ok(Started::Later(target_ticket))
        }
        Ok(Started::Now(answer, pending)) => {
            asker.link_end(ticket);
            asker.asks_end();
            Ok(Started::Now(answer, pending))
        }
        Err(error) => {
            asker.link_end(ticket);
            asker.asks_end();
            Err(error)
        }
    }
}

pub(super) unsafe extern "C" fn start(
    this: *mut c_void,
    target: u32,
    args: *const Cell<'_>,
    ticket: u64,
    out: *mut Answer,
) -> u32 {
    // SAFETY: `this` is a table. `free` may still close its flows.
    let inside = unsafe { Table::enter(this) }.filter(|inside| !inside.freeing || target == doors::FLOW_CLOSE);
    let Some(inside) = inside else {
        // SAFETY: the asker gave room for one answer.
        unsafe { ptr::write(out, failure(FAILED, "closed", "the module is closed")) };
        return NOW;
    };
    let asker = inside.core();
    let answer = guarded(asker, None, || {
        Some(match ask(asker, target, ticket, args) {
            Ok(Started::Later(_)) => None,
            Ok(Started::Now(answer, _)) => Some(answer),
            Err(error) => Some(failure(FAILED, &error.code, &error.message)),
        })
    });
    // Made only after a panic: every ask comes this way.
    let answer = answer.unwrap_or_else(|| Some(failure(FAILED, "engine", "the engine failed; see the log")));
    match answer {
        None => LATER,
        Some(answer) => {
            // SAFETY: the asker gave room for one answer, and nothing was written there yet.
            unsafe { ptr::write(out, answer) };
            NOW
        }
    }
}

/// A hint, as the contract says: the answer still comes, and it goes to the asker
/// as usual. Only the module that was asked hears the cancel.
pub(super) unsafe extern "C" fn cancel(this: *mut c_void, ticket: u64) {
    // SAFETY: `this` is a table.
    let Some(inside) = (unsafe { Table::enter(this) }) else {
        return;
    };
    let asker = inside.core();
    guarded(asker, (), || {
        if let Some(switch) = asker.link_switch(ticket) {
            switch.cancel();
            return;
        }
        let Some((target, target_ticket)) = asker.link_of(ticket) else {
            return;
        };
        if let Some((provider, _, instance, _)) = route_flow(&asker.registry, target) {
            // SAFETY: the target is open while this asker's ask is open (its set is alive).
            unsafe { (provider.module.cancel)(instance, target_ticket) };
        }
    });
}
