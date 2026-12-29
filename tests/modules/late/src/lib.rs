//! Fixture `late`: answers a call after the engine has cancelled it. It breaks the
//! rule on purpose, to test that the engine ignores an answer that comes too late.
//! `wait` answers 50 ms after it starts. `cancel` does nothing. It keeps every other
//! rule: `close` is answered only after all its threads have ended, because the table
//! of the engine may be freed right after that answer.

use std::ffi::c_void;
use std::mem::{forget, size_of};
use std::ptr;
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use v2_abi::{Answer, Cell, Done, Head, Host, LATER, Module, Service, Text, VERSION, service_kind};

/// The instance: the table of the engine, kept as a number so that threads may hold it,
/// and the threads that may still use it.
struct Late {
    host: usize,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

/// Gives one answer to the engine, from any thread.
///
/// # Safety
/// `host` is the table of the engine, alive while the instance is.
unsafe fn deliver(host: usize, ticket: u64) {
    let table = host as *const Host;
    // SAFETY: promised by the caller.
    let table = unsafe { &*table };
    let mut items = [Done { ticket, answer: Answer::EMPTY }];
    // SAFETY: the engine takes the items over, so they are not dropped here.
    unsafe { (table.done)(table.this, items.as_mut_ptr(), 1) };
    forget(items);
}

unsafe extern "C" fn check(_settings: *const Cell<'_>, out: *mut Answer) {
    // SAFETY: the engine gives room for one answer.
    unsafe { out.write(Answer::EMPTY) };
}

unsafe extern "C" fn open(host: *const Host, _settings: *const Cell<'_>, ticket: u64, _out: *mut Answer) -> *mut c_void {
    let host = host as usize;
    // SAFETY: `close` waits for this thread, and the table lives until after `close`.
    let opening = thread::spawn(move || unsafe { deliver(host, ticket) });
    Box::into_raw(Box::new(Late { host, threads: Mutex::new(vec![opening]) })).cast()
}

unsafe extern "C" fn start(instance: *mut c_void, _service: u32, _args: *const Cell<'_>, ticket: u64, _out: *mut Answer) -> u32 {
    // SAFETY: the engine gives back the pointer of `open`.
    let late = unsafe { &*instance.cast::<Late>() };
    let host = late.host;
    let answering = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        // SAFETY: `close` waits for this thread, and the table lives until after `close`.
        unsafe { deliver(host, ticket) };
    });
    late.threads.lock().unwrap_or_else(PoisonError::into_inner).push(answering);
    LATER
}

unsafe extern "C" fn cancel(_instance: *mut c_void, _ticket: u64) {}

unsafe extern "C" fn done(_to: *mut c_void, _items: *mut Done, _len: usize) {}

unsafe extern "C" fn stopping(_instance: *mut c_void) {}

unsafe extern "C" fn stopped(instance: *mut c_void, ticket: u64) {
    // SAFETY: the engine gives back the pointer of `open`.
    let host = unsafe { &*instance.cast::<Late>() }.host;
    // SAFETY: the table lives until the instance is freed.
    unsafe { deliver(host, ticket) };
}

unsafe extern "C" fn close(instance: *mut c_void, ticket: u64) {
    // SAFETY: the engine gives back the pointer of `open`.
    let late = unsafe { &*instance.cast::<Late>() };
    let threads = std::mem::take(&mut *late.threads.lock().unwrap_or_else(PoisonError::into_inner));
    for thread in threads {
        // A thread that panicked has ended too.
        let _ = thread.join();
    }
    // SAFETY: the table lives until the instance is freed.
    unsafe { deliver(late.host, ticket) };
}

unsafe extern "C" fn free(instance: *mut c_void) {
    // SAFETY: `open` made the pointer with `Box::into_raw`; it is freed once.
    drop(unsafe { Box::from_raw(instance.cast::<Late>()) });
}

static SERVICE: [Service; 1] = [Service { name: Text::new("late.wait/1"), kind: service_kind::CALL }];

static TABLE: Module = Module {
    head: Head { version: VERSION, size: size_of::<Module>() as u32 },
    name: Text::new("late"),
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
