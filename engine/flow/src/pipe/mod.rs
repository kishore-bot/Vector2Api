//! One sender, one reader, and the sender waits while the buffer is full. For
//! cold flows: the source is read only as fast as the reader asks.
//!
//! Costs: a send or a read takes one lock that only these two sides share. A
//! send wakes the reader only when it waits, and a read wakes the sender only
//! when it waits. The items are moved, never copied.

mod read;
mod send;

use std::collections::VecDeque;
use std::sync::Arc;
use std::task::Waker;

pub use read::PipeReader;
pub use send::{CloseWatch, PipeSender};

use crate::outcome::Fault;
use crate::sync::Mutex;

/// How much a pipe holds. An item larger than `bytes` goes through alone when
/// the pipe is empty, up to [`MAX_ITEM`](crate::MAX_ITEM).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// 1 to 256.
    pub items: usize,
    /// 1 MiB at most.
    pub bytes: usize,
}

impl Limits {
    const MAX_ITEMS: usize = 256;
    const MAX_BYTES: usize = 1 << 20;

    fn clamped(self) -> Self {
        Limits {
            items: self.items.clamp(1, Self::MAX_ITEMS),
            bytes: self.bytes.min(Self::MAX_BYTES),
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            items: 8,
            bytes: Self::MAX_BYTES,
        }
    }
}

/// Makes a pipe. `size` says how many bytes an item holds; it is called once
/// for each item, never under the lock. `E` is the error a sender can end with.
pub fn pipe<T, E>(limits: Limits, size: fn(&T) -> usize) -> (PipeSender<T, E>, PipeReader<T, E>) {
    let shared = Arc::new(Shared {
        limits: limits.clamped(),
        size,
        state: Mutex::new(State {
            queue: VecDeque::new(),
            bytes: 0,
            tail: Tail::Open,
            closed: false,
            reader: None,
            sender: None,
            watch: None,
        }),
    });
    (PipeSender::new(shared.clone()), PipeReader::new(shared))
}

struct Shared<T, E> {
    limits: Limits,
    size: fn(&T) -> usize,
    state: Mutex<State<T, E>>,
}

struct State<T, E> {
    /// Each item with its size, so that `size` runs once.
    queue: VecDeque<(T, usize)>,
    bytes: usize,
    tail: Tail<E>,
    /// The reader is gone.
    closed: bool,
    reader: Option<Waker>,
    sender: Option<Waker>,
    watch: Option<Waker>,
}

/// What comes after the items in the queue.
enum Tail<E> {
    Open,
    /// The normal end, or a fault that was already given.
    Done,
    Broke(Fault<E>),
}
