//! An answer that takes long is for a caller, and the access of a caller can end while
//! it is sent: a logout, an account that is switched off, a role that is taken away.
//! The engine asks again as it does for a live session, and then breaks the answer off.
//! A token that only ran out is no such end: the answer may come to its end.

use std::future::Future as _;
use std::net::IpAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::task::Context;
use std::time::Duration;

use http::{HeaderMap, Method};
use tokio::time::{Instant, sleep};
use v2_core::Response;
use v2_runtime::{Head, Service, Still};
use v2_security::KEEP;

use crate::live::UNJUDGED;

/// How long an answer may still be sent after the token of its caller ran out.
const AFTER_TOKEN: Duration = Duration::from_secs(15 * 60);

/// The head of the request, kept for as long as its answer is sent.
struct Asked {
    method: Method,
    path: Box<str>,
    query: Box<str>,
    headers: HeaderMap,
    peer: Option<IpAddr>,
}

/// Puts the watch on an answer that is not complete yet. `head`: of a request with a caller.
pub(crate) fn watch(service: &Arc<dyn Service>, head: Head<'_>, response: &mut Response) {
    let Some(parts) = response.parts.take() else { return };
    let asked = Asked {
        method: head.method.clone(),
        path: head.path.into(),
        query: head.query.into(),
        headers: head.headers.clone(),
        peer: head.peer,
    };
    let service = service.clone();
    let mut watch = Watch { unjudged: 0, ran_out: None };
    let mut next = Box::pin(sleep(KEEP));
    response.parts = Some(parts.unless(move |cx: &mut Context<'_>| {
        // Polled once more after each answer, so that the timer wakes the task again.
        while next.as_mut().poll(cx).is_ready() {
            let head = Head {
                method: &asked.method,
                path: &asked.path,
                query: &asked.query,
                headers: &asked.headers,
                peer: asked.peer,
            };
            let still = catch_unwind(AssertUnwindSafe(|| service.still_served(&head)));
            let now = Instant::now();
            if watch.ends(still.unwrap_or(Still::Ended), now) {
                return true;
            }
            next.as_mut().reset(now + KEEP);
        }
        false
    }));
}

struct Watch {
    /// How often in a row nobody could say it.
    unjudged: u8,
    ran_out: Option<Instant>,
}

impl Watch {
    fn ends(&mut self, still: Still, now: Instant) -> bool {
        self.unjudged = if still == Still::Unjudged { self.unjudged + 1 } else { 0 };
        match still {
            Still::Allowed => false,
            Still::Ended => true,
            Still::Unjudged => self.unjudged == UNJUDGED,
            Still::RanOut => now.duration_since(*self.ran_out.get_or_insert(now)) >= AFTER_TOKEN,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_ends_an_answer() {
        let start = Instant::now();
        let fresh = || Watch { unjudged: 0, ran_out: None };
        assert!(fresh().ends(Still::Ended, start));
        let mut watch = fresh();
        for _ in 0..10 {
            assert!(!watch.ends(Still::Allowed, start));
        }
        // A yes in between counts from the beginning.
        for _ in 0..2 {
            assert!(!watch.ends(Still::Unjudged, start) && !watch.ends(Still::Unjudged, start));
            assert!(!watch.ends(Still::Allowed, start));
        }
        assert!(!watch.ends(Still::RanOut, start));
        assert!(!watch.ends(Still::RanOut, start + AFTER_TOKEN - KEEP));
        // A logout counts also after the end of the token.
        assert!(watch.ends(Still::Ended, start + KEEP));
        assert!(watch.ends(Still::RanOut, start + AFTER_TOKEN));
    }
}
