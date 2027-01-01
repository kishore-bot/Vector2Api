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
        self.heap.push(Timer { when, seq: self.next, handle });
        let mut at = self.heap.len() - 1;
        while at > 0 {
            let up = (at - 1) / ARITY;
            if !self.heap[at].before(&self.heap[up]) {
                break;
            }
            self.heap.swap(at, up);
            at = up;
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

    fn sink(&mut self, mut at: usize) {
        let len = self.heap.len();
        loop {
            let from = at * ARITY + 1;
            if from >= len {
                return;
            }
            let mut least = from;
            for child in from + 1..(from + ARITY).min(len) {
                if self.heap[child].before(&self.heap[least]) {
                    least = child;
                }
            }
            if !self.heap[least].before(&self.heap[at]) {
                return;
            }
            self.heap.swap(at, least);
            at = least;
        }
    }

    /// Takes out every timer that `gone` names, and orders the rest again.
    #[cold]
    #[inline(never)]
    pub(super) fn compact(&mut self, gone: impl Fn(&Py<PyAny>) -> bool, trash: &mut Vec<Py<PyAny>>) {
        let mut kept = Vec::with_capacity(self.heap.len());
        for timer in self.heap.drain(..) {
            if gone(&timer.handle) {
                trash.push(timer.handle);
            } else {
                kept.push(timer);
            }
        }
        self.heap = kept;
        for at in (0..self.heap.len() / ARITY + 1).rev() {
            self.sink(at);
        }
        let cap = self.heap.capacity();
        if cap > 512 && self.heap.len() * 4 <= cap {
            self.shrink();
        }
    }
}
