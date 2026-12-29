//! `engine.body/1`: `[number INT]` -> BYTES, the next piece of the request body
//! of a route with `body = "flow"`, or NULL at its end. The number is what the
//! route got in place of the body. The client is read only when a piece is asked.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use v2_abi::{Answer, Cell, FAILED, OK, REFUSED, Value};
use v2_loader::{Completer, Owned, Switch, cell_answer, failure};
use v2_runtime::{BodyFault, BodyPieces};

/// The bodies of the requests that run now.
static BODIES: LazyLock<Mutex<HashMap<i64, Arc<BodyPieces>>>> = LazyLock::new(Mutex::default);
static NEXT: AtomicI64 = AtomicI64::new(1);

fn bodies() -> MutexGuard<'static, HashMap<i64, Arc<BodyPieces>>> {
    BODIES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A body that a module may ask for, until this is dropped.
pub(super) struct Registered(pub(super) i64);

pub(super) fn register(pieces: BodyPieces) -> Registered {
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    bodies().insert(number, Arc::new(pieces));
    Registered(number)
}

impl Drop for Registered {
    fn drop(&mut self) {
        bodies().remove(&self.0);
    }
}

fn refused(fault: BodyFault) -> Answer {
    let (code, message) = match fault {
        BodyFault::Gone => ("E_GONE", "the client left before the body ended"),
        BodyFault::TooLarge => ("E_TOO_LARGE", "the request body is too large"),
        BodyFault::Slow => ("E_DEADLINE", "the client sent the body too slowly"),
        BodyFault::Bad => ("E_VALIDATION", "the request body does not match its head"),
    };
    failure(REFUSED, code, message)
}

fn number_of(args: &Cell<'_>) -> Option<i64> {
    let Value::List(items) = args.get() else { return None };
    let [number] = items else { return None };
    match number.get() {
        Value::Int(number) => Some(number),
        _ => None,
    }
}

pub(super) fn answer(runtime: Option<tokio::runtime::Handle>, args: &Cell<'_>, switch: &Arc<Switch>, done: Completer) {
    let Some(number) = number_of(args) else {
        return done.answer(failure(FAILED, "args", "engine.body takes [number]"));
    };
    let pieces = bodies().get(&number).cloned();
    let (Some(pieces), Some(runtime)) = (pieces, runtime) else {
        return done.answer(failure(REFUSED, "E_NOT_FOUND", "no request body has this number: its request ended"));
    };
    let task = runtime.spawn(async move {
        match pieces.next().await {
            Ok(Some(piece)) => done.answer(cell_answer(OK, Owned::Bytes(piece))),
            Ok(None) => done.answer(cell_answer(OK, Owned::Null)),
            Err(fault) => done.answer(refused(fault)),
        }
    });
    // A dropped task drops the completer, which answers that the call was cancelled.
    let abort = task.abort_handle();
    switch.arm(move || abort.abort());
}
