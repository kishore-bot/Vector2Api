//! The id that ties the lines of one request (or run of work) to each other and to
//! the `X-Request-Id` of its answer. Made when a line or an answer first needs it.

use std::cell::RefCell;
use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, OnceLock};

use crate::pulse::Trace;

#[derive(Debug, Default)]
pub struct RequestId {
    /// Its trace id is the id, also when a trusted caller named the trace.
    trace: Option<Arc<Trace>>,
    made: OnceLock<Box<str>>,
}

/// The longest name of a run of work that is taken as its id.
const MOST_NAMED: usize = 128;

impl RequestId {
    #[must_use]
    pub fn new(trace: Option<Arc<Trace>>) -> Self {
        Self { trace, made: OnceLock::new() }
    }

    /// The id that the module gave a run of work. A name that could break a log
    /// line is not taken.
    #[must_use]
    pub fn named(name: &str) -> Self {
        let clean = !name.is_empty() && name.len() <= MOST_NAMED && name.bytes().all(|byte| byte.is_ascii_graphic());
        let made = OnceLock::new();
        if clean {
            let _ = made.set(Box::from(name));
        }
        Self { trace: None, made }
    }

    pub fn get(&self) -> &str {
        self.made.get_or_init(|| match self.trace_id() {
            Some(id) => id.into(),
            None => fresh().into(),
        })
    }

    /// The id, only when something asked for it already.
    #[must_use]
    pub fn made(&self) -> Option<&str> {
        self.made.get().map(AsRef::as_ref)
    }

    /// The trace of the request in hex; None without Pulse, or once it was recorded.
    #[must_use]
    pub fn trace_id(&self) -> Option<String> {
        let context = self.trace.as_ref()?.context()?;
        Some(context.trace_id.iter().map(|byte| format!("{byte:02x}")).collect())
    }
}

/// An id that nobody can guess or meet twice.
#[must_use]
pub fn fresh() -> String {
    static SEED: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    static MADE: AtomicU64 = AtomicU64::new(0);
    format!("{:016x}", SEED.hash_one(MADE.fetch_add(1, Relaxed)))
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<RequestId>>> = const { RefCell::new(None) };
}

/// Makes `id` the one of this thread, until the guard is dropped.
pub struct Current(Option<Arc<RequestId>>);

#[must_use]
pub fn enter(id: Arc<RequestId>) -> Current {
    Current(CURRENT.replace(Some(id)))
}

impl Drop for Current {
    fn drop(&mut self) {
        CURRENT.set(self.0.take());
    }
}

/// The id of the request that this thread works on.
#[must_use]
pub fn current() -> Option<Arc<RequestId>> {
    CURRENT.with_borrow(Clone::clone)
}

#[cfg(test)]
mod tests {
    use super::{RequestId, current, enter};
    use std::sync::Arc;

    #[test]
    fn made_once_and_only_when_asked() {
        let id = RequestId::new(None);
        assert_eq!(id.made(), None);
        let text = id.get().to_owned();
        assert_eq!((id.made(), text.len()), (Some(text.as_str()), 16));
    }

    #[test]
    fn a_name_with_a_line_break_is_not_taken() {
        assert_eq!(RequestId::named("job-7").made(), Some("job-7"));
        for wrong in ["", "a\nb", "a b", &"x".repeat(129)] {
            assert_eq!(RequestId::named(wrong).made(), None, "{wrong:?}");
        }
    }

    #[test]
    fn the_current_one_is_put_back() {
        let (one, two) = (Arc::new(RequestId::new(None)), Arc::new(RequestId::new(None)));
        let _one = enter(one.clone());
        drop(enter(two));
        assert!(current().is_some_and(|now| Arc::ptr_eq(&now, &one)));
    }
}
