//! The table of one instance, which its module gets as `Host`. It is never
//! freed: a module may keep it in a thread of its own, also past `free`. After
//! that its functions only refuse. The cost is one small block for each instance
//! that was opened in this process.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering::SeqCst};
use std::thread;
use std::time::{Duration, Instant};

use v2_abi::{Head, Host, Use};

use super::{Core, callbacks};

const OPEN: u8 = 0;
/// The instance is about to be freed: nothing new is asked, but `free` may still
/// answer, log and close its flows.
const FREEING: u8 = 1;
/// The instance is freed, and its core may be gone.
const GONE: u8 = 2;

pub(crate) struct Table {
    host: Host,
    /// What `host.uses` points at. Never changed, so the pointer stays right.
    _uses: Box<[Use]>,
    core: *const Core,
    state: AtomicU8,
    /// Calls of the module that run in the engine now.
    inside: AtomicUsize,
}

// SAFETY: the table is only read but for its atomics, and `core` is reached only
// through `Table::enter`, while the core is alive. A `Core` is made for any thread.
unsafe impl Send for Table {}
unsafe impl Sync for Table {}

/// A call of a module that runs. The core lives at least this long.
pub(super) struct Entered {
    table: &'static Table,
    pub freeing: bool,
}

impl Entered {
    pub(super) fn core(&self) -> &Core {
        // SAFETY: the core waits in `gone` for every `Entered` before it ends.
        unsafe { &*self.table.core }
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        self.table.inside.fetch_sub(1, SeqCst);
    }
}

impl Table {
    /// Makes the table of `core` and keeps it for the life of the process.
    pub(super) fn new(core: *const Core, uses: Vec<Use>) -> &'static Self {
        let uses = uses.into_boxed_slice();
        let table = Box::into_raw(Box::new(Self {
            host: Host {
                head: Head::of::<Host>(),
                this: std::ptr::null_mut(),
                done: callbacks::done,
                log: callbacks::log,
                find: callbacks::find,
                start: callbacks::start,
                cancel: callbacks::cancel,
                uses: uses.as_ptr(),
                uses_len: uses.len(),
                test: if crate::test::testing() { &raw const crate::test::SHARED } else { std::ptr::null() },
            },
            _uses: uses,
            core,
            state: AtomicU8::new(OPEN),
            inside: AtomicUsize::new(0),
        }));
        // SAFETY: the block was just made and is never freed; nobody else has it yet.
        unsafe {
            (*table).host.this = table.cast::<c_void>();
            &*table
        }
    }

    pub(super) fn host(&self) -> *const Host {
        &raw const self.host
    }

    /// `None` once the instance is freed.
    ///
    /// # Safety
    /// `this` is the `this` of a table.
    pub(super) unsafe fn enter(this: *mut c_void) -> Option<Entered> {
        // SAFETY: promised by the caller; a table is never freed.
        let table: &'static Self = unsafe { &*this.cast::<Self>() };
        if table.state.load(SeqCst) == GONE {
            return None;
        }
        table.inside.fetch_add(1, SeqCst);
        let state = table.state.load(SeqCst);
        let entered = Entered { table, freeing: state == FREEING };
        (state != GONE).then_some(entered)
    }

    /// Before `free`: no new ask starts from here on. False when a call that
    /// runs did not end within `limit`.
    pub(super) fn freeing(&self, limit: Duration) -> bool {
        self.state.store(FREEING, SeqCst);
        self.empty(Some(limit))
    }

    /// After `free`, and before the core ends. False as [`Table::freeing`].
    pub(super) fn gone(&self, limit: Option<Duration>) -> bool {
        self.state.store(GONE, SeqCst);
        self.empty(limit)
    }

    fn empty(&self, limit: Option<Duration>) -> bool {
        let since = Instant::now();
        while self.inside.load(SeqCst) > 0 {
            if limit.is_some_and(|limit| since.elapsed() >= limit) {
                return false;
            }
            thread::sleep(Duration::from_millis(1));
        }
        true
    }
}
