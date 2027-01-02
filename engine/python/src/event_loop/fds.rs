//! What is watched, in 64-slot pages indexed by fd with sparse fallback for
//! high/Windows socket handles. Idle pages and buffers are reclaimed after turns.

use std::io;

use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::prelude::*;

use super::os::{Change, Poller, READ, WRITE};
use super::tcp::TcpTransport;

const PAGE_BITS: usize = 6;
const PAGE_SIZE: usize = 1 << PAGE_BITS;
const MAX_PAGED_FD: usize = 1 << 16;

pub(super) enum Watcher {
    Callback(Py<PyAny>),
    Transport(Py<TcpTransport>),
    ServerDrain(Box<(Py<crate::host::Server>, Py<PyAny>)>),
    ModuleDrain(Py<PyAny>),
}

impl Watcher {
    fn visit(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        match self {
            Self::Callback(handle) | Self::ModuleDrain(handle) => visit.call(handle),
            Self::Transport(transport) => visit.call(transport),
            Self::ServerDrain(pair) => {
                visit.call(&pair.0)?;
                visit.call(&pair.1)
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

    fn is_idle(&self) -> bool {
        self.wanted() == 0 && self.source.is_none()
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
struct FdsTables {
    pages: Vec<Option<Box<[Slot; PAGE_SIZE]>>>,
    sparse: Vec<(usize, Slot)>,
}

impl FdsTables {
    #[inline]
    fn slot(&self, fd: i32) -> Option<&Slot> {
        let at = usize::try_from(fd).ok()?;
        if at < MAX_PAGED_FD {
            let page = self.pages.get(at >> PAGE_BITS)?.as_ref()?;
            Some(&page[at & (PAGE_SIZE - 1)])
        } else {
            let pos = self.sparse.binary_search_by_key(&at, |(k, _)| *k).ok()?;
            Some(&self.sparse[pos].1)
        }
    }

    #[inline]
    fn slot_mut(&mut self, fd: i32) -> Option<&mut Slot> {
        let at = usize::try_from(fd).ok()?;
        if at < MAX_PAGED_FD {
            let page = self.pages.get_mut(at >> PAGE_BITS)?.as_mut()?;
            Some(&mut page[at & (PAGE_SIZE - 1)])
        } else {
            let pos = self.sparse.binary_search_by_key(&at, |(k, _)| *k).ok()?;
            Some(&mut self.sparse[pos].1)
        }
    }

    fn ensure_slot(&mut self, at: usize) -> &mut Slot {
        if at < MAX_PAGED_FD {
            let p_idx = at >> PAGE_BITS;
            if p_idx >= self.pages.len() {
                self.pages.resize_with(p_idx + 1, || None);
            }
            let page = self.pages[p_idx].get_or_insert_with(|| Box::new(std::array::from_fn(|_| Slot::default())));
            &mut page[at & (PAGE_SIZE - 1)]
        } else {
            match self.sparse.binary_search_by_key(&at, |(k, _)| *k) {
                Ok(pos) => &mut self.sparse[pos].1,
                Err(pos) => {
                    self.sparse.insert(pos, (at, Slot::default()));
                    &mut self.sparse[pos].1
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Fds {
    tables: FdsTables,
    dirty: Vec<i32>,
    needs_reclaim: bool,
}

impl Fds {
    #[inline]
    pub(super) fn slot(&self, fd: i32) -> Option<&Slot> {
        self.tables.slot(fd)
    }

    pub(super) fn interest(&self, fd: i32) -> u32 {
        self.slot(fd).map_or(0, Slot::wanted)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Slot> {
        self.tables.pages.iter().flatten().flat_map(|page| page.iter()).chain(self.tables.sparse.iter().map(|(_, s)| s))
    }

    /// The fd whose source is this object, for one that no longer knows its fd.
    pub(super) fn of(&self, source: &Bound<'_, PyAny>) -> Option<i32> {
        for (p_idx, page) in self.tables.pages.iter().enumerate() {
            if let Some(page) = page {
                for (sub, slot) in page.iter().enumerate() {
                    if slot.source.as_ref().is_some_and(|held| held.is(source)) {
                        return i32::try_from((p_idx << PAGE_BITS) + sub).ok();
                    }
                }
            }
        }
        for (fd, slot) in &self.tables.sparse {
            if slot.source.as_ref().is_some_and(|held| held.is(source)) {
                return i32::try_from(*fd).ok();
            }
        }
        None
    }

    /// Returns the source that was there before, to be dropped outside borrows.
    pub(super) fn set_source(&mut self, fd: i32, source: Option<Py<PyAny>>) -> Option<Py<PyAny>> {
        let slot = self.tables.slot_mut(fd)?;
        let idle = source.is_none() && slot.wanted() == 0;
        let old = std::mem::replace(&mut slot.source, source);
        if idle {
            self.needs_reclaim = true;
        }
        old
    }

    /// Registers a watcher for one side of `fd` and returns any replaced watcher.
    pub(super) fn watch(&mut self, poller: &Poller, fd: i32, side: u32, watcher: Watcher) -> io::Result<Option<Watcher>> {
        let at = usize::try_from(fd).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let slot = self.tables.ensure_slot(at);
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
        let Some(slot) = self.tables.slot_mut(fd) else {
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
            let source = slot.source.take();
            self.needs_reclaim = true;
            return (old, source);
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
            let Some(slot) = self.tables.slot_mut(fd) else {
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

    #[inline]
    pub(super) fn current(&self, fd: i32, generation: u32) -> Option<&Slot> {
        self.slot(fd).filter(|slot| slot.generation == generation)
    }

    #[inline]
    pub(super) fn needs_reclaim(&self) -> bool {
        self.needs_reclaim
    }

    /// Drops completely idle 64-slot pages and sparse entries after a turn's events finish.
    #[cold]
    #[inline(never)]
    pub(super) fn reclaim(&mut self) {
        self.needs_reclaim = false;
        if !self.tables.sparse.is_empty() {
            self.tables.sparse.retain(|(_, s)| !s.is_idle());
            let cap = self.tables.sparse.capacity();
            if cap > 32 && self.tables.sparse.len() * 4 <= cap {
                self.tables.sparse.shrink_to((self.tables.sparse.len() * 2).max(16));
            }
        }
        for entry in &mut self.tables.pages {
            if entry.as_ref().is_some_and(|page| page.iter().all(Slot::is_idle)) {
                *entry = None;
            }
        }
        while self.tables.pages.last().is_some_and(Option::is_none) {
            self.tables.pages.pop();
        }
        let pcap = self.tables.pages.capacity();
        if pcap > 32 && self.tables.pages.len() * 4 <= pcap {
            self.tables.pages.shrink_to((self.tables.pages.len() * 2).max(16));
        }
        if self.dirty.is_empty() && self.dirty.capacity() > 64 {
            self.dirty.shrink_to(16);
        }
    }
}
