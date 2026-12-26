//! `map`, `filter` and `take` on the items of a flow. There are no more: normal
//! code does the rest, and every operator is work for each item.

use super::Flow;
use crate::error::Error;
use crate::value::Val;

/// What the operators make of one item.
#[derive(Debug)]
pub enum Step<T> {
    Give(T),
    Skip,
    /// The last item: the flow is closed after it.
    Last(T),
    Stop,
}

/// A flow whose items go through `map`, `filter` and `take`.
#[derive(Debug)]
pub struct Shaped<F> {
    /// `None` when it is over.
    flow: Option<Flow>,
    step: F,
}

impl Flow {
    /// Each item as `f` makes it.
    pub fn map<T>(self, mut f: impl FnMut(Val) -> T) -> Shaped<impl FnMut(Val) -> Step<T>> {
        Shaped { flow: Some(self), step: move |item| Step::Give(f(item)) }
    }

    /// Only the items that `keep` says yes to.
    pub fn filter(self, mut keep: impl FnMut(&Val) -> bool) -> Shaped<impl FnMut(Val) -> Step<Val>> {
        Shaped {
            flow: Some(self),
            step: move |item| if keep(&item) { Step::Give(item) } else { Step::Skip },
        }
    }

    /// The first `count` items. Then the flow is closed.
    pub fn take(self, count: usize) -> Shaped<impl FnMut(Val) -> Step<Val>> {
        Shaped { flow: (count > 0).then_some(self), step: Step::Give }.take(count)
    }
}

impl<T, F: FnMut(Val) -> Step<T>> Shaped<F> {
    /// Each item as `f` makes it.
    pub fn map<U>(self, mut f: impl FnMut(T) -> U) -> Shaped<impl FnMut(Val) -> Step<U>> {
        let Shaped { flow, mut step } = self;
        Shaped {
            flow,
            step: move |item| match step(item) {
                Step::Give(item) => Step::Give(f(item)),
                Step::Last(item) => Step::Last(f(item)),
                Step::Skip => Step::Skip,
                Step::Stop => Step::Stop,
            },
        }
    }

    /// Only the items that `keep` says yes to.
    pub fn filter(self, mut keep: impl FnMut(&T) -> bool) -> Shaped<impl FnMut(Val) -> Step<T>> {
        let Shaped { flow, mut step } = self;
        Shaped {
            flow,
            step: move |item| match step(item) {
                Step::Give(item) if keep(&item) => Step::Give(item),
                Step::Last(item) if keep(&item) => Step::Last(item),
                Step::Give(_) | Step::Skip => Step::Skip,
                Step::Last(_) | Step::Stop => Step::Stop,
            },
        }
    }

    /// The first `count` items that come this far. Then the flow is closed.
    pub fn take(self, count: usize) -> Shaped<impl FnMut(Val) -> Step<T>> {
        let Shaped { flow, mut step } = self;
        let mut left = count;
        Shaped {
            flow: flow.filter(|_| count > 0),
            step: move |item| match step(item) {
                Step::Give(item) if left > 1 => {
                    left -= 1;
                    Step::Give(item)
                }
                Step::Give(item) | Step::Last(item) if left > 0 => {
                    left = 0;
                    Step::Last(item)
                }
                Step::Skip if left > 0 => Step::Skip,
                _ => Step::Stop,
            },
        }
    }

    /// The next items that are left of one block or more, never none. `None` is
    /// the end. Cancelling loses nothing.
    ///
    /// # Errors
    /// The flow failed.
    pub async fn next(&mut self) -> Result<Option<Vec<T>>, Error> {
        loop {
            let Some(flow) = &mut self.flow else {
                return Ok(None);
            };
            let Some(block) = flow.next().await? else {
                self.flow = None;
                return Ok(None);
            };
            // Nothing waits from here on, so a cancel cannot drop a part of the block.
            let mut made = Vec::with_capacity(block.len());
            for item in block.values() {
                match (self.step)(item) {
                    Step::Give(item) => made.push(item),
                    Step::Skip => {}
                    Step::Last(item) => {
                        made.push(item);
                        self.flow = None;
                        break;
                    }
                    Step::Stop => {
                        self.flow = None;
                        break;
                    }
                }
            }
            if !made.is_empty() {
                return Ok(Some(made));
            }
        }
    }
}
