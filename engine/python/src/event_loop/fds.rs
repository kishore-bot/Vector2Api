//! What is watched, in a table indexed by fd. Adding a new fd and taking the
//! last interest away hit `epoll_ctl` immediately; interest flips batch for one turn.

use std::io;

use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::prelude::*;

use super::os::{Change, Poller, READ, WRITE};
use super::tcp::TcpTransport;

pub(super) enum Watcher {
    Callback(Py<PyAny>),
    Transport(Py<TcpTransport>),
    ServerDrain {
        server: Py<crate::host::Server>,
        handle: Py<PyAny>,
    },
    ModuleDrain(Py<PyAny>),
}

impl Watcher {
    fn visit(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        match self {
            Self::Callback(handle) | Self::ModuleDrain(handle) => visit.call(handle),
            Self::Transport(transport) => visit.call(transport),
            Self::ServerDrain { server, handle } => {
                visit.call(server)?;
                visit.call(handle)
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Slot {
    /// Incremented when an fd loses all watches so stale epoll events drop.
    generation: u32,
    kernel: u32,
    dirty: bool,
    pub(super) reader: Option<Watcher>,
    pub(super) writer: Option<Watcher>,
    /// The object the fd was taken from, to find it again after it was closed.
    pub(super) source: Option<Py<PyAny>>,
}

impl Slot {
    fn wanted(&self) -> u32 {
        (if self.reader.is_some() { READ } else { 0 }) | (if self.writer.is_some() { WRITE } else { 0 })
    }

    fn side(&mut self, side: u32) -> &mut Option<Watcher> {
        if side == READ { &mut self.reader } else { &mut self.writer }
    }

    pub(super) fn visit(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        if let Some(reader) = &self.reader {
            reader.visit(visit)?;
        }
        if let Some(writer) = &self.writer {
            writer.visit(visit)?;
        }
        visit.call(&self.source)
    }
}

#[derive(Default)]
pub(super) struct Fds {
    slots: Vec<Slot>,
    dirty: Vec<i32>,
}

impl Fds {
    pub(super) fn slot(&self, fd: i32) -> Option<&Slot> {
        self.slots.get(usize::try_from(fd).ok()?)
    }

    pub(super) fn interest(&self, fd: i32) -> u32 {
        self.slot(fd).map_or(0, Slot::wanted)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Slot> {
        self.slots.iter()
    }

    /// The fd whose source is this object, for one that no longer knows its fd.
    pub(super) fn of(&self, source: &Bound<'_, PyAny>) -> Option<i32> {
        let found = self.slots.iter().position(|slot| slot.source.as_ref().is_some_and(|held| held.is(source)));
        found.and_then(|at| i32::try_from(at).ok())
    }

    /// Returns the source that was there before, to be dropped outside borrows.
    pub(super) fn set_source(&mut self, fd: i32, source: Option<Py<PyAny>>) -> Option<Py<PyAny>> {
        let slot = self.slots.get_mut(usize::try_from(fd).ok()?)?;
        std::mem::replace(&mut slot.source, source)
    }

    /// Registers a watcher for one side of `fd` and returns any replaced watcher.
    pub(super) fn watch(&mut self, poller: &Poller, fd: i32, side: u32, watcher: Watcher) -> io::Result<Option<Watcher>> {
        let at = usize::try_from(fd).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        if at >= self.slots.len() {
            if at >= 1 << 24 {
                return Err(io::Error::from(io::ErrorKind::InvalidInput));
            }
            self.slots.resize_with(at + 1, Slot::default);
        }
        let slot = &mut self.slots[at];
        let wanted = slot.wanted() | side;
        if slot.kernel == 0 {
            poller.change(Change::Add, fd, slot.generation, wanted)?;
            slot.kernel = wanted;
        } else if slot.kernel != wanted && !slot.dirty {
            slot.dirty = true;
            self.dirty.push(fd);
        }
        Ok(slot.side(side).replace(watcher))
    }

    /// Removes one side of `fd`; returns `(replaced_watcher, dropped_source)`.
    pub(super) fn unwatch(&mut self, poller: &Poller, fd: i32, side: u32) -> (Option<Watcher>, Option<Py<PyAny>>) {
        let Some(slot) = usize::try_from(fd).ok().and_then(|at| self.slots.get_mut(at)) else {
            return (None, None);
        };
        let old = slot.side(side).take();
        if old.is_none() {
            return (None, None);
        }
        if slot.wanted() == 0 {
            let _ = poller.change(Change::Delete, fd, slot.generation, 0);
            slot.kernel = 0;
            slot.generation = slot.generation.wrapping_add(1);
            return (old, slot.source.take());
        }
        if !slot.dirty {
            slot.dirty = true;
            self.dirty.push(fd);
        }
        (old, None)
    }

    /// Flushes batched `epoll_ctl` modifications before waiting.
    pub(super) fn flush(&mut self, poller: &Poller) {
        for fd in self.dirty.drain(..) {
            let Some(slot) = usize::try_from(fd).ok().and_then(|at| self.slots.get_mut(at)) else {
                continue;
            };
            slot.dirty = false;
            let wanted = slot.wanted();
            if wanted == 0 || wanted == slot.kernel {
                continue;
            }
            let changed = poller.change(Change::Modify, fd, slot.generation, wanted);
            if changed.is_ok() || poller.change(Change::Add, fd, slot.generation, wanted).is_ok() {
                slot.kernel = wanted;
            }
        }
    }

    pub(super) fn current(&self, fd: i32, generation: u32) -> Option<&Slot> {
        self.slot(fd).filter(|slot| slot.generation == generation)
    }
}
