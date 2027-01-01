//! The timers: a 4-ary heap ordered by time, then by the order of the calls.

use pyo3::prelude::*;

const ARITY: usize = 4;

pub(super) struct Timer {
    pub(super) when: f64,
    pub(super) seq: u64,
    pub(super) handle: Py<PyAny>,
}

impl Timer {
    fn before(&self, other: &Self) -> bool {
        match self.when.total_cmp(&other.when) {
            std::cmp::Ordering::Less => true,
            std::cmp::Ordering::Equal => self.seq < other.seq,
            std::cmp::Ordering::Greater => false,
        }
    }
}

#[derive(Default)]
pub(super) struct Timers {
    heap: Vec<Timer>,
    next: u64,
}

impl Timers {
    pub(super) fn len(&self) -> usize {
        self.heap.len()
    }

    pub(super) fn first(&self) -> Option<&Timer> {
        self.heap.first()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Timer> {
        self.heap.iter()
    }

    pub(super) fn push(&mut self, when: f64, handle: Py<PyAny>) {
        self.next += 1;
        let item = Timer { when, seq: self.next, handle };
        let len = self.heap.len();
        self.heap.reserve(1);
        // SAFETY: `reserve(1)` ensures `base.add(len)` is writable; `Timer::before` cannot panic,
        // so the vacant slot `base.add(at)` is always filled before `set_len(len + 1)`.
        unsafe {
            let base = self.heap.as_mut_ptr();
            let mut at = len;
            while at > 0 {
                let up = (at - 1) / ARITY;
                if !item.before(&*base.add(up)) {
                    break;
                }
                std::ptr::write(base.add(at), std::ptr::read(base.add(up)));
                at = up;
            }
            std::ptr::write(base.add(at), item);
            self.heap.set_len(len + 1);
        }
    }

    pub(super) fn pop(&mut self) -> Option<Timer> {
        if self.heap.is_empty() {
            return None;
        }
        let first = self.heap.swap_remove(0);
        self.sink(0);
        let cap = self.heap.capacity();
        if cap > 512 && self.heap.len() * 4 <= cap {
            self.shrink();
        }
        Some(first)
    }

    #[cold]
    #[inline(never)]
    fn shrink(&mut self) {
        let cap = self.heap.capacity();
        self.heap.shrink_to((self.heap.len() * 2).max(256).min(cap));
    }

    /// # Safety
    /// `base` must point to at least `len` initialized `Timer` values, and `from < len`.
    #[inline]
    unsafe fn least_child(base: *const Timer, from: usize, len: usize) -> usize {
        let mut least = from;
        let end = (from + ARITY).min(len);
        for child in from + 1..end {
            // SAFETY: `child < end <= len` and `least < len`.
            if unsafe { (*base.add(child)).before(&*base.add(least)) } {
                least = child;
            }
        }
        least
    }

    fn sink(&mut self, mut at: usize) {
        let len = self.heap.len();
        let from = at * ARITY + 1;
        if from >= len {
            return;
        }
        // SAFETY: `from < len`, so `at < len` and `least < len`.
        let least = unsafe { Self::least_child(self.heap.as_ptr(), from, len) };
        if !self.heap[least].before(&self.heap[at]) {
            return;
        }
        // SAFETY: `at < len` and `least > at`, so slots never overlap; `Timer::before` cannot panic.
        unsafe {
            let base = self.heap.as_mut_ptr();
            let item = std::ptr::read(base.add(at));
            std::ptr::write(base.add(at), std::ptr::read(base.add(least)));
            at = least;
            loop {
                let from = at * ARITY + 1;
                if from >= len {
                    break;
                }
                let least = Self::least_child(base, from, len);
                if !(*base.add(least)).before(&item) {
                    break;
                }
                std::ptr::write(base.add(at), std::ptr::read(base.add(least)));
                at = least;
            }
            std::ptr::write(base.add(at), item);
        }
    }

    /// Takes out every timer that `gone` names, and orders the rest again.
    #[cold]
    #[inline(never)]
    pub(super) fn compact(&mut self, mut gone: impl FnMut(&Py<PyAny>) -> bool, trash: &mut Vec<Py<PyAny>>) {
        let mut i = 0;
        while i < self.heap.len() {
            if gone(&self.heap[i].handle) {
                trash.push(self.heap.swap_remove(i).handle);
            } else {
                i += 1;
            }
        }
        if self.heap.len() > 1 {
            for at in (0..=(self.heap.len() - 2) / ARITY).rev() {
                self.sink(at);
            }
        }
        let cap = self.heap.capacity();
        if cap > 512 && self.heap.len() * 4 <= cap {
            self.shrink();
        }
    }
}
