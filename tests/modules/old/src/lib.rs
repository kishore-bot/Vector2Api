//! Fixture `old`: its table has another major version, so the engine must refuse it.
//! The functions do nothing, because the engine must never call them.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;

use v2_abi::{Answer, Cell, Done, Head, Host, Module, Text, VERSION};

unsafe extern "C" fn check(_settings: *const Cell<'_>, _out: *mut Answer) {}

unsafe extern "C" fn open(_host: *const Host, _settings: *const Cell<'_>, _ticket: u64, _out: *mut Answer) -> *mut c_void {
    ptr::null_mut()
}

unsafe extern "C" fn start(_instance: *mut c_void, _service: u32, _args: *const Cell<'_>, _ticket: u64, _out: *mut Answer) -> u32 {
    0
}

unsafe extern "C" fn cancel(_instance: *mut c_void, _ticket: u64) {}

unsafe extern "C" fn done(_to: *mut c_void, _items: *mut Done, _len: usize) {}

unsafe extern "C" fn stopping(_instance: *mut c_void) {}

unsafe extern "C" fn stopped(_instance: *mut c_void, _ticket: u64) {}

unsafe extern "C" fn close(_instance: *mut c_void, _ticket: u64) {}

unsafe extern "C" fn free(_instance: *mut c_void) {}

static TABLE: Module = Module {
    head: Head { version: VERSION + 1, size: size_of::<Module>() as u32 },
    name: Text::new("old"),
    release: Text::new("0.0.1"),
    services: ptr::null(),
    services_len: 0,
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
