//! What a read or a send can answer.

use std::fmt;

use crate::MAX_ITEM;

/// After a block was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Got {
    /// Ask again: more may come.
    More,
    /// The normal end. The block may still hold the last items.
    End,
}

/// Why a flow broke. It is given once, after the items that came before it.
/// It is never a normal end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault<E> {
    /// The sender went away without saying that it was done (a panic, a task
    /// that was dropped).
    Dropped,
    Failed(E),
}

impl<E: fmt::Display> fmt::Display for Fault<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fault::Dropped => {
                f.write_str("the sender stopped before the end: end it with finish or fail")
            }
            Fault::Failed(error) => error.fmt(f),
        }
    }
}

impl<E: fmt::Display + fmt::Debug> std::error::Error for Fault<E> {}

/// Why an item was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    /// Nobody will read it any more: stop producing.
    Closed,
    /// The bytes of the item, more than [`MAX_ITEM`].
    TooLarge(usize),
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SendError::Closed => f.write_str("the flow is closed"),
            SendError::TooLarge(size) => write!(
                f,
                "one item has {size} bytes and may have {MAX_ITEM} at most: send smaller items"
            ),
        }
    }
}

impl std::error::Error for SendError {}

/// Why [`PipeSender::try_send`](crate::PipeSender::try_send) gave the item back.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrySendError<T> {
    Full(T),
    Closed(T),
    TooLarge(T),
}

// By hand, so that `T` needs no `Debug` and its content stays out of logs.
impl<T> fmt::Debug for TrySendError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TrySendError::Full(_) => "Full",
            TrySendError::Closed(_) => "Closed",
            TrySendError::TooLarge(_) => "TooLarge",
        })
    }
}

/// Why a reader or an item was not let in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Closed, or the app is stopping.
    Closed,
    /// The channel has its limit of readers.
    Readers(usize),
    /// Every key of the hub is in use.
    Keys(usize),
    /// The item has more bytes than [`MAX_ITEM`].
    TooLarge(usize),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::Closed => f.write_str("the flow is closed"),
            Refused::Readers(limit) => write!(
                f,
                "this flow has {limit} readers, its limit: raise the limit of readers"
            ),
            Refused::Keys(limit) => write!(
                f,
                "all {limit} keys of this flow are in use: raise the limit of keys"
            ),
            Refused::TooLarge(size) => SendError::TooLarge(*size).fmt(f),
        }
    }
}

impl std::error::Error for Refused {}
