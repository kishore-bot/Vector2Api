//! Fixture `silent`: `wait` never answers until the instance is closed. Then every
//! waiting call gets `CANCELLED`, and `close` is answered last. It breaks no rule:
//! it only shows how long a call may stay open.

use std::ffi::c_void;
use std::mem::{forget, size_of};
use std::ptr;
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use v2_abi::{Answer, CANCELLED, Cell, Done, Head, Host, LATER, Module, Service, Text, VERSION, service_kind};

/// The instance: the table of the engine, the tickets that wait, and the thread that
/// answers `open`.
struct Silent {
    host: usize,
    pending: Mutex<Vec<u64>>,
    opening: Mutex<Option<JoinHandle<()>>>,
}

/// Gives one answer with `status` to the engine.
///
/// # Safety
/// `host` is the table of the engine, alive while the instance is.
unsafe fn deliver(host: usize, ticket: u64, status: u32) {
    let table = host as *const Host;
    // SAFETY: promised by the caller.
    let table = unsafe { &*table };
    let answer = Answer::EMPTY;
    let answer = if status == CANCELLED {
        // SAFETY: no pointer is set, so there is nothing to free.
        unsafe { Answer::from_parts(CANCELLED, v2_abi::shape::NOTHING, ptr::null(), 0, ptr::null_mut(), no_free) }
    } else {
        answer
    };
    let mut items = [Done { ticket, answer }];
    // SAFETY: the engine takes the items over, so they are not dropped here.
    unsafe { (table.done)(table.this, items.as_mut_ptr(), 1) };
    forget(items);
}

unsafe extern "C" fn no_free(_owner: *mut c_void) {}

unsafe extern "C" fn check(_settings: *const Cell<'_>, out: *mut Answer) {
    // SAFETY: the engine gives room for one answer.
    unsafe { out.write(Answer::EMPTY) };
}

unsafe extern "C" fn open(host: *const Host, _settings: *const Cell<'_>, ticket: u64, _out: *mut Answer) -> *mut c_void {
    let host = host as usize;
    // SAFETY: `close` waits for this thread, and the table lives until after `close`.
    let opening = thread::spawn(move || unsafe { deliver(host, ticket, 0) });
    Box::into_raw(Box::new(Silent { host, pending: Mutex::new(Vec::new()), opening: Mutex::new(Some(opening)) })).cast()
}

unsafe extern "C" fn start(instance: *mut c_void, _service: u32, _args: *const Cell<'_>, ticket: u64, _out: *mut Answer) -> u32 {
    // SAFETY: the engine gives back the pointer of `open`.
    let silent = unsafe { &*instance.cast::<Silent>() };
    silent.pending.lock().unwrap_or_else(PoisonError::into_inner).push(ticket);
    LATER
}

unsafe extern "C" fn cancel(_instance: *mut c_void, _ticket: u64) {}

unsafe extern "C" fn done(_to: *mut c_void, _items: *mut Done, _len: usize) {}

unsafe extern "C" fn stopping(_instance: *mut c_void) {}

unsafe extern "C" fn stopped(instance: *mut c_void, ticket: u64) {
    // SAFETY: the engine gives back the pointer of `open`.
    let silent = unsafe { &*instance.cast::<Silent>() };
    // SAFETY: the table lives until the instance is freed.
    unsafe { deliver(silent.host, ticket, 0) };
}

unsafe extern "C" fn close(instance: *mut c_void, ticket: u64) {
    // SAFETY: the engine gives back the pointer of `open`.
    let silent = unsafe { &*instance.cast::<Silent>() };
    // The table may be freed right after the answer to `close`, so no thread may use it then.
    let opening = silent.opening.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(opening) = opening {
        // A thread that panicked has ended too.
        let _ = opening.join();
    }
    let waiting: Vec<u64> = std::mem::take(&mut *silent.pending.lock().unwrap_or_else(PoisonError::into_inner));
    for pending in waiting {
        // SAFETY: the table lives until the instance is freed.
        unsafe { deliver(silent.host, pending, CANCELLED) };
    }
    // SAFETY: as above.
    unsafe { deliver(silent.host, ticket, 0) };
}

unsafe extern "C" fn free(instance: *mut c_void) {
    // SAFETY: `open` made the pointer with `Box::into_raw`; it is freed once.
    drop(unsafe { Box::from_raw(instance.cast::<Silent>()) });
}

static SERVICE: [Service; 1] = [Service { name: Text::new("silent.wait/1"), kind: service_kind::CALL }];

static TABLE: Module = Module {
    head: Head { version: VERSION, size: size_of::<Module>() as u32 },
    name: Text::new("silent"),
    release: Text::new("1.0.0"),
    services: SERVICE.as_ptr(),
    services_len: 1,
    check,
    open,
    start,
    cancel,
    done,
    stopping,
    stopped,
    close,
    free,
};

#[unsafe(no_mangle)]
pub extern "C" fn v2_module() -> *const Module {
    ptr::from_ref(&TABLE)
}
