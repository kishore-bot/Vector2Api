//! Streams and events between modules, the engine and Python.
//!
//! Only data and the wakers of `std::task`: no runtime, no Python, so a module
//! on tokio and Python on asyncio use the same code.
//!
//! - [`pipe`]: one sender, one reader, the sender waits. For cold flows.
//! - [`Channel`]: many readers share the items, the sender never waits, a slow
//!   reader loses the oldest ones and knows how many.
//! - [`Hub`]: channels by key (the tenant).
//!
//! Items travel in blocks: one ask takes all that is ready, so there is one
//! wake-up for many items. Every buffer has a limit. A read that is cancelled
//! loses nothing: items leave a buffer only in the poll that hands them over.
//!
//! No waker is woken and no item is dropped while a lock is held.

mod channel;
mod hub;
mod outcome;
mod pipe;
mod sync;
mod wake;

pub use channel::{Channel, Producer, Reader, Setting};
pub use hub::Hub;
pub use outcome::{Fault, Got, Refused, SendError, TrySendError};
pub use pipe::{CloseWatch, Limits, PipeReader, PipeSender, pipe};

/// The most bytes of one item. A larger one is refused.
pub const MAX_ITEM: usize = 16 << 20;
