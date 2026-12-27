//! Closing a set when one module does not end. Fake tables, no library. Not run
//! yet: run after all coding. It takes `CLOSE_LIMIT`.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use v2_abi::{Answer, Cell, Done, Head, Host, LATER, Module, Text};

use super::Set;
use crate::host::Core;
use crate::instance::Instance;
use crate::registry::{Provider, Registry};

static FREED: AtomicUsize = AtomicUsize::new(0);

/// The instance is the table of the engine.
unsafe extern "C" fn open(host: *const Host, _: *const Cell<'_>, ticket: u64, _: *mut Answer) -> *mut c_void {
    // SAFETY: the table lives until the instance is freed.
    unsafe { answer(host, ticket) };
    host.cast_mut().cast()
}

/// # Safety
/// `host` is the table of a live core.
unsafe fn answer(host: *const Host, ticket: u64) {
    let mut items = [Done { ticket, answer: Answer::EMPTY }];
    // SAFETY: promised by the caller; the engine takes the items over.
    unsafe { ((*host).done)((*host).this, items.as_mut_ptr(), 1) };
    std::mem::forget(items);
}

unsafe extern "C" fn check(_: *const Cell<'_>, _: *mut Answer) {}
unsafe extern "C" fn start(_: *mut c_void, _: u32, _: *const Cell<'_>, _: u64, _: *mut Answer) -> u32 {
    LATER
}
unsafe extern "C" fn cancel(_: *mut c_void, _: u64) {}
unsafe extern "C" fn cancel_all(_: *mut c_void) {}
unsafe extern "C" fn done(_: *mut c_void, _: *mut Done, _: usize) {}
unsafe extern "C" fn close(instance: *mut c_void, ticket: u64) {
    // SAFETY: `open` gave the table of the engine.
    unsafe { answer(instance.cast(), ticket) };
}
unsafe extern "C" fn never(_: *mut c_void, _: u64) {}
unsafe extern "C" fn free(_: *mut c_void) {
    FREED.fetch_add(1, Relaxed);
}

/// Opens one fake module for each name, in order. Only `stuck` never answers close.
fn set_of(names: &[&'static str]) -> Set {
    let table = |name: &'static str| -> &'static Module {
        Box::leak(Box::new(Module {
            head: Head::of::<Module>(),
            name: Text::new(name),
            release: Text::new("0"),
            services: ptr::null(),
            services_len: 0,
            check,
            open,
            start,
            cancel,
            done,
            stopping: cancel_all,
            stopped: close,
            close: if name == "stuck" { never } else { close },
            free,
        }))
    };
    let providers = names.iter().map(|name| Provider {
        name: (*name).into(),
        module: table(name),
        services: Vec::new(),
        private: Vec::new(),
        flows: Vec::new(),
        instance: OnceLock::new(),
        core: OnceLock::new(),
    });
    let registry = Arc::new(Registry::new(providers.collect(), Vec::new()));
    let opened = names.iter().enumerate().map(|(at, name)| {
        let core = Core::new(name, at, registry.clone(), 8, Vec::new());
        Instance::open_table(name, table(name), core, &Cell::NULL).expect("opens")
    });
    let opened = opened.collect();
    let names = names.iter().map(|name| (*name).to_owned()).collect();
    Set { registry, opened, names, told: Default::default(), asked: Default::default() }
}

/// One test, because the two halves share the count.
#[test]
fn what_a_stuck_module_may_still_call_is_not_freed() {
    set_of(&["first", "second"]).close();
    assert_eq!(FREED.load(Relaxed), 2);
    // `user` was opened last, so nobody calls it: it is freed. `used` was opened
    // before the stuck one, which may call it, so it stays.
    set_of(&["used", "stuck", "user"]).close();
    assert_eq!(FREED.load(Relaxed), 3);
    // Each module says at once that its work ended, and is asked only once.
    let mut set = set_of(&["idle"]);
    assert!(set.stopped().done());
    assert!(set.stopped().done());
    set.close();
}
