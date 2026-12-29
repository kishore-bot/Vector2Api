//! Sending into a channel.

use std::sync::Arc;

use super::Inner;
use crate::MAX_ITEM;
use crate::outcome::SendError;
use crate::sync::{Ordering, lock};
use crate::wake::Later;

impl<T, E> Inner<T, E> {
    pub(crate) fn send(&self, item: impl Into<Arc<T>>) -> Result<(), SendError> {
        // Before the item is even put in an `Arc`.
        if !self.setting.stay && self.gate.load(Ordering::SeqCst) == 0 {
            return Ok(());
        }
        let item = item.into();
        let size = (self.setting.size)(&item);
        if size > MAX_ITEM {
            return Err(SendError::TooLarge(size));
        }
        self.push(item, size)
    }

    fn push(&self, item: Arc<T>, size: usize) -> Result<(), SendError> {
        // The number of the next item when `item` was found to differ from the
        // one before it.
        let mut checked = None;
        loop {
            let mut state = lock(&self.state);
            if state.end.is_some() {
                return Err(SendError::Closed);
            }
            if let Some(same) = self.setting.same
                && let Some((last, _)) = state.ring.back()
                && checked != Some(state.next())
            {
                // The comparison is code of the type: it runs without the lock,
                // and again if another send came in between.
                let (last, next) = (last.clone(), state.next());
                drop(state);
                if same(&last, &item) {
                    return Ok(());
                }
                checked = Some(next);
                continue;
            }
            if state.readers == 0 && !self.setting.stay {
                // The last reader left after the first look.
                return Ok(());
            }
            let mut gone = Later::new();
            state.ring.push_back((item, size));
            state.bytes += size;
            state.trim(self.setting.room(), self.setting.bytes, &mut gone);
            let wakes = self.wake_readers(&mut state);
            drop(state);
            drop(gone);
            wakes.wake_all();
            return Ok(());
        }
    }
}
