//! Runs of marked methods ("work") on their way to the Python thread. They have a
//! queue of their own in the inbox, so they never take a place of a request.

use v2_abi::{CANCELLED, OK, REFUSED};
use v2_core::limits::Permit;
use v2_loader::{Completer, Owned, cell_answer, failure};
use v2_schema::Data;
use v2_security::Verified;

/// One run that a module asked for.
pub(crate) struct WorkJob {
    /// Given by the inbox.
    pub id: u64,
    /// The number of the method.
    pub work: usize,
    /// The asker: the tenant and user of the module's row. None without a tenant.
    pub who: Option<Verified>,
    pub input: Data,
    pub seconds: u64,
    /// What the module calls this work, for `vector2._loop.work_id`.
    pub name: Option<String>,
    pub reply: WorkReply,
}

/// The one answer of `engine.work/1`, and the seat it holds. Dropped without an
/// answer, the module is told that the work was cancelled.
pub(crate) struct WorkReply {
    done: Option<Completer>,
    seat: Option<Permit>,
}

impl WorkReply {
    /// Stands in until the reply is set. It answers nothing.
    pub(crate) fn empty() -> Self {
        Self {
            done: None,
            seat: None,
        }
    }

    pub(crate) fn new(done: Completer, seat: Permit) -> Self {
        Self {
            done: Some(done),
            seat: Some(seat),
        }
    }

    /// The run did not start.
    pub(crate) fn refuse(mut self, code: &str, message: &str) {
        self.seat.take();
        if let Some(done) = self.done.take() {
            done.answer(failure(REFUSED, code, message));
        }
    }

    /// `[status, body]`. The seat is free before the module hears, so it may ask again.
    pub(crate) fn finish(mut self, status: u16, body: Vec<u8>) {
        self.seat.take();
        if let Some(done) = self.done.take() {
            let answer = vec![Owned::Int(status.into()), Owned::Bytes(body.into())];
            done.answer(cell_answer(OK, Owned::List(answer)));
        }
    }
}

impl Drop for WorkReply {
    fn drop(&mut self) {
        self.seat.take();
        if let Some(done) = self.done.take() {
            done.answer(failure(CANCELLED, "E_CANCELLED", "the work was cancelled"));
        }
    }
}
