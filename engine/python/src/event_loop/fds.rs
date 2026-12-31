//! What is watched, in a table with the fd as index. Adding a new fd and taking
//! the last interest away reach the kernel at once: the first can fail, and after
//! the second the fd may be closed. Other changes are joined for one turn.

use std::io;

use pyo3::prelude::*;

use super::poll::{Change, Poller, READ, WRITE};

#[derive(Default)]
pub(super) struct Slot {
    /// Counts up when the fd is given up, so late events of it are dropped.
    generation: u32,
    kernel: u32,
    dirty: bool,
    pub(super) reader: Option<Py<PyAny>>,
    pub(super) writer: Option<Py<PyAny>>,
    /// The object the fd was taken from, to find it again after it was closed.
    pub(super) source: Option<Py<PyAny>>,
}

impl Slot {
    fn wanted(&self) -> u32 {
        (if self.reader.is_some() { READ } else { 0 }) | (if self.writer.is_some() { WRITE } else { 0 })
    }

    fn side(&mut self, side: u32) -> &mut Option<Py<PyAny>> {
        if side == READ { &mut self.reader } else { &mut self.writer }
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

    /// Returns the source that was there before, to be dropped outside the lock.
    pub(super) fn set_source(&mut self, fd: i32, source: Option<Py<PyAny>>) -> Option<Py<PyAny>> {
        let slot = self.slots.get_mut(usize::try_from(fd).ok()?)?;
        std::mem::replace(&mut slot.source, source)
    }

    /// Returns the handle that was there before.
    pub(super) fn watch(&mut self, poller: &Poller, fd: i32, side: u32, handle: Py<PyAny>) -> io::Result<Option<Py<PyAny>>> {
        let at = usize::try_from(fd).map_err(|_| io::Error::from(rustix::io::Errno::BADF))?;
        if at >= self.slots.len() {
            // A number no process has: without this a wrong fd would grow the table.
            if at >= 1 << 24 {
                return Err(rustix::io::Errno::BADF.into());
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
        Ok(slot.side(side).replace(handle))
    }

    /// Returns the handle that was there, and the source once nothing is watched.
    pub(super) fn unwatch(&mut self, poller: &Poller, fd: i32, side: u32) -> (Option<Py<PyAny>>, Option<Py<PyAny>>) {
        let Some(slot) = usize::try_from(fd).ok().and_then(|at| self.slots.get_mut(at)) else {
            return (None, None);
        };
        let old = slot.side(side).take();
        if old.is_none() {
            return (None, None);
        }
        if slot.wanted() == 0 {
            // Closed already: the kernel has dropped it, and there is nothing to say.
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

    /// Before a wait.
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
            // Closed and opened again under this number without a remove: add it.
            let changed = poller.change(Change::Modify, fd, slot.generation, wanted);
            if changed.is_ok() || poller.change(Change::Add, fd, slot.generation, wanted).is_ok() {
                slot.kernel = wanted;
            }
        }
    }

    /// The slot of an event, unless it is of an earlier use of the number.
    pub(super) fn current(&self, fd: i32, generation: u32) -> Option<&Slot> {
        self.slot(fd).filter(|slot| slot.generation == generation)
    }
}
