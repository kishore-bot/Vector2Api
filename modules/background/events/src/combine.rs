//! Ends that need the counter row are taken together. Each caller puts its item
//! in a queue and waits for its answer or for the lock of the row. Who gets the
//! lock works for up to [`BLOCK`] waiting items, so a process has at most one
//! connection at the row. No task of its own: the callers do the work.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;
use v2_db_use::{Reason, reason};
use v2_sdk::Error;

/// The most items of one block.
const BLOCK: usize = 100;

type Answer = oneshot::Sender<Result<bool, Error>>;

pub(crate) struct Combiner<T> {
    waiting: Mutex<VecDeque<(T, Answer)>>,
    /// Held by the one of this process that works under the counter row.
    pub(crate) row: tokio::sync::Mutex<()>,
}

impl<T> Default for Combiner<T> {
    fn default() -> Self {
        Self { waiting: Mutex::default(), row: tokio::sync::Mutex::default() }
    }
}

/// Takes the item of a caller that left out of the queue.
struct Place<'a, T> {
    all: &'a Combiner<T>,
    answer: oneshot::Receiver<Result<bool, Error>>,
}

impl<T> Drop for Place<'_, T> {
    fn drop(&mut self) {
        self.answer.close();
        self.all.queue().retain(|(_, send)| !send.is_closed());
    }
}

impl<T> Combiner<T> {
    fn queue(&self) -> MutexGuard<'_, VecDeque<(T, Answer)>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends `item` in a block. `block` does its items in one transaction, all or
    /// none, and gives one answer for each.
    ///
    /// # Errors
    /// Those of `block`. Busy when the one who had the item was stopped.
    pub(crate) async fn end(
        &self,
        item: T,
        block: impl AsyncFn(&[T]) -> Result<Vec<bool>, Error>,
    ) -> Result<bool, Error> {
        let (send, answer) = oneshot::channel();
        self.queue().push_back((item, send));
        let mut place = Place { all: self, answer };
        loop {
            tokio::select! {
                biased;
                answer = &mut place.answer => return answer.unwrap_or_else(|_| {
                    Err(Error::refused("E_UNAVAILABLE", "the block of this end was stopped, try again"))
                }),
                _row = self.row.lock() => self.serve(&block).await,
            }
        }
    }

    /// One block. A drop on the way drops the answers of the taken items.
    async fn serve(&self, block: &impl AsyncFn(&[T]) -> Result<Vec<bool>, Error>) {
        let (items, answers): (Vec<T>, Vec<Answer>) = {
            let mut queue = self.queue();
            let many = queue.len().min(BLOCK);
            queue.drain(..many).unzip()
        };
        if items.is_empty() {
            return;
        }
        let tell = |answer: Answer, result| drop(answer.send(result));
        match block(&items).await {
            Ok(ended) => answers.into_iter().zip(ended).for_each(|(answer, ended)| tell(answer, Ok(ended))),
            Err(error) if items.len() == 1 || reason(&error) == Reason::Busy => {
                answers.into_iter().for_each(|answer| tell(answer, Err(error.clone())));
            }
            // One bad item must not stop the others: each on its own.
            Err(_) => {
                let mut busy = None;
                for (item, answer) in items.iter().zip(answers) {
                    // A busy database is not asked once more for every item: the
                    // row would stay taken for one timeout after the other.
                    if let Some(error) = &busy {
                        tell(answer, Err(Error::clone(error)));
                        continue;
                    }
                    let ended = block(std::slice::from_ref(item)).await;
                    busy = ended.as_ref().err().filter(|error| reason(error) == Reason::Busy).cloned();
                    tell(answer, ended.map(|ended| ended.first() == Some(&true)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
