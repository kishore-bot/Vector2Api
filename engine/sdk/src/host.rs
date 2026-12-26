//! The engine as seen by a module: find a service, log, answer, ask.
//!
//! The table of the engine lives until the instance is freed, so every use here is
//! inside that time.

use v2_abi::{self as abi, Answer, Done, NOT_FOUND, Text};
#[cfg(feature = "async")]
use v2_abi::Cell;
#[cfg(feature = "async")]
use std::ptr;

use crate::module::Remote;

/// How serious a log line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warn,
    Info,
}

/// A safe handle to the table of the engine. Copy it freely.
#[derive(Clone, Copy, Debug)]
pub struct Host {
    raw: *const abi::Host,
}

// The table is only read. Its functions may be called from any thread.
unsafe impl Send for Host {}
unsafe impl Sync for Host {}

impl Host {
    /// # Safety
    /// `raw` is the table of the engine, and it lives until the instance is freed.
    pub(crate) unsafe fn from_raw(raw: *const abi::Host) -> Self {
        Self { raw }
    }

    fn table(&self) -> &abi::Host {
        // SAFETY: the engine keeps the table until the instance is freed, and every
        // user of a `Host` is inside that time.
        unsafe { &*self.raw }
    }

    /// The entry of `uses` at `place`, as the engine found it.
    #[cfg(feature = "async")]
    pub(crate) fn used(&self, place: usize) -> Option<abi::Use> {
        let table = self.table();
        if place >= table.uses_len {
            return None;
        }
        // SAFETY: the table has `uses_len` entries at `uses`, which live and do
        // not change as long as the table does.
        Some(unsafe { *table.uses.add(place) })
    }

    /// Finds a service of another module, for example `db.run/1`. `entry` is
    /// the name of a settings entry, such as `logs` for `@db("logs")`, or empty.
    /// Call it once in `open`, and keep the result.
    #[must_use]
    pub fn find(&self, service: &str, entry: &str) -> Option<Remote> {
        let table = self.table();
        // SAFETY: the function belongs to the table; the texts live for the call.
        let found = unsafe { (table.find)(table.this, Text::new(service), Text::new(entry)) };
        (found != NOT_FOUND).then_some(Remote(found))
    }

    /// Writes one line to the log of the app. Never log a secret.
    pub fn log(&self, level: Level, message: &str) {
        let table = self.table();
        let level = match level {
            Level::Error => abi::level::ERROR,
            Level::Warn => abi::level::WARN,
            Level::Info => abi::level::INFO,
        };
        // SAFETY: the function belongs to the table; the text lives for the call.
        unsafe { (table.log)(table.this, level, Text::new(message)) };
    }

    /// Starts a call of another module. `out` is filled only when the answer is `NOW`.
    #[cfg(feature = "async")]
    pub(crate) fn start(&self, remote: Remote, args: &Cell<'_>, ticket: u64, out: *mut Answer) -> u32 {
        let table = self.table();
        // SAFETY: the arguments live until the call returns; `out` has room for one answer.
        unsafe { (table.start)(table.this, remote.0, ptr::from_ref(args), ticket, out) }
    }

    /// Tells the engine that nobody waits for `ticket` any more.
    #[cfg(feature = "async")]
    pub(crate) fn cancel(&self, ticket: u64) {
        let table = self.table();
        // SAFETY: the function belongs to the table.
        unsafe { (table.cancel)(table.this, ticket) };
    }

    /// Gives one answer to the engine.
    pub(crate) fn answer(&self, ticket: u64, answer: Answer) {
        self.answer_all(&mut vec![Done { ticket, answer }]);
    }

    /// Gives answers to the engine in one call. The engine takes them over.
    pub(crate) fn answer_all(&self, items: &mut Vec<Done>) {
        let table = self.table();
        // SAFETY: the engine moves every item out, so the vector must forget them.
        unsafe {
            (table.done)(table.this, items.as_mut_ptr(), items.len());
            items.set_len(0);
        }
    }
}
