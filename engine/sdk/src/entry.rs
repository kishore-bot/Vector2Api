//! The functions the engine calls, one set for each module type. Each body runs
//! inside `catch_unwind`, so a panic becomes an answer and never crosses C.

use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;

use v2_abi::{self as abi, Answer, Cell, Done, NOW};
#[cfg(feature = "async")]
use v2_abi::LATER;

use crate::args::Args;
use crate::error::Error;
use crate::guard::catch;
use crate::instance::{self, Instance, Start};
use crate::module::{Module, Settings};

/// Checks the settings. Answers in `out`.
///
/// # Safety
/// `settings` is one list cell, and `out` has room for one answer.
pub(crate) unsafe extern "C" fn check<M: Module>(settings: *const Cell<'_>, out: *mut Answer) {
    let result = catch(|| {
        // SAFETY: the engine passes a live cell for the call.
        let args = unsafe { Args::from_ptr(settings) }?;
        M::check(&M::Settings::parse(args)?)
    });
    let answer = match result {
        Ok(()) => Answer::EMPTY,
        Err(error) => error.into_answer(),
    };
    // SAFETY: `out` has room for one answer and is written once.
    unsafe { out.write(answer) };
}

/// Makes an instance. Returns null only when `open` panicked, with the reason in `out`.
///
/// # Safety
/// The pointers are live for the call, and `out` has room for one answer.
pub(crate) unsafe extern "C" fn open<M: Module>(
    host: *const abi::Host,
    settings: *const Cell<'_>,
    ticket: u64,
    out: *mut Answer,
) -> *mut c_void {
    match panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the engine keeps both pointers for the instance's life.
        unsafe { instance::open::<M>(host, settings, ticket) }
    })) {
        Ok(raw) => raw,
        Err(payload) => {
            // SAFETY: `out` has room for one answer and is written once.
            unsafe { out.write(Error::panicked(payload.as_ref()).into_answer()) };
            ptr::null_mut()
        }
    }
}

/// Starts a service. Gives `NOW` with `out` filled, or `LATER` with `out` untouched.
///
/// # Safety
/// `instance` came from `open`, and `args` is one list cell that lives for the call.
pub(crate) unsafe extern "C" fn start<M: Module>(
    instance: *mut c_void,
    service: u32,
    args: *const Cell<'_>,
    ticket: u64,
    out: *mut Answer,
) -> u32 {
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the engine gives back the pointer of `open`, until `free`.
        let instance = unsafe { &*instance.cast::<Instance<M>>() };
        instance.start(service, args, ticket)
    }));
    match result {
        Ok(Start::Now(answer)) => {
            // SAFETY: `out` has room for one answer and is written once.
            unsafe { out.write(answer) };
            NOW
        }
        #[cfg(feature = "async")]
        Ok(Start::Later) => LATER,
        Err(payload) => {
            // SAFETY: `out` has room for one answer and is written once.
            unsafe { out.write(Error::panicked(payload.as_ref()).into_answer()) };
            NOW
        }
    }
}

/// Nobody waits for the ticket any more.
///
/// # Safety
/// `instance` came from `open`.
pub(crate) unsafe extern "C" fn cancel<M: Module>(instance: *mut c_void, ticket: u64) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the engine gives back the pointer of `open`, until `free`.
        unsafe { &*instance.cast::<Instance<M>>() }.cancel(ticket);
    }));
}

/// Gives the answers of the calls that this instance made to other modules.
///
/// # Safety
/// `to` came from `open`; `items` has `len` answers that the function takes over.
pub(crate) unsafe extern "C" fn done<M: Module>(to: *mut c_void, items: *mut abi::Done, len: usize) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the engine gives back the pointer of `open`, until `free`.
        let instance = unsafe { &*to.cast::<Instance<M>>() };
        let mut taken: Vec<Done> = Vec::with_capacity(len);
        for index in 0..len {
            // SAFETY: the engine moves each item out, and nobody reads it again.
            taken.push(unsafe { ptr::read(items.add(index)) });
        }
        instance.done(taken);
    }));
}

/// The stop of the app has begun.
///
/// # Safety
/// `instance` came from `open`.
pub(crate) unsafe extern "C" fn stopping<M: Module>(instance: *mut c_void) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the engine gives back the pointer of `open`, until `free`.
        unsafe { &*instance.cast::<Instance<M>>() }.stopping();
    }));
}

/// Answers the ticket when the work that the module wants to end has ended.
///
/// # Safety
/// `instance` came from `open`.
pub(crate) unsafe extern "C" fn stopped<M: Module>(instance: *mut c_void, ticket: u64) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the engine gives back the pointer of `open`, until `free`.
        unsafe { &*instance.cast::<Instance<M>>() }.stopped(ticket);
    }));
}

/// No new calls. The running ones end, and the ticket is answered last.
///
/// # Safety
/// `instance` came from `open`.
pub(crate) unsafe extern "C" fn close<M: Module>(instance: *mut c_void, ticket: u64) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the engine gives back the pointer of `open`, until `free`.
        unsafe { &*instance.cast::<Instance<M>>() }.close(ticket);
    }));
}

/// Frees the instance. Called once, after `close` has been answered.
///
/// # Safety
/// `instance` came from `open`, and is not used afterwards.
pub(crate) unsafe extern "C" fn free<M: Module>(instance: *mut c_void) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `open` made the pointer with `Box::into_raw`, and it is freed once.
        drop(unsafe { Box::from_raw(instance.cast::<Instance<M>>()) });
    }));
}
