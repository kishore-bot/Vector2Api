//! `engine.session_next/1`, `engine.session_send/1` and `engine.session_close/1`:
//! how a module works with a session that it serves. A number belongs to one
//! module; it carries a generation, so an old one never fits a new session.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::time::{Instant, timeout_at};
use v2_abi::{Answer, Cell, FAILED, OK, REFUSED, Value};
use v2_loader::{Completer, Numbers, Owned, Switch, cell_answer, failure};
use v2_runtime::{Frame, Incoming, Received, Sent, SessionLink};

use super::session_route::allowed;

/// More than `max_live` of any sensible app: the seats are the real limit.
const LIMIT: usize = 1 << 16;

struct Live {
    module: Arc<str>,
    link: Arc<SessionLink>,
    changed: Arc<Notify>,
    patience: Duration,
}

static LIVE: Mutex<Numbers<Arc<Live>>> = Mutex::new(Numbers::new(LIMIT));

fn table() -> MutexGuard<'static, Numbers<Arc<Live>>> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A session that a module may work with, until this is dropped.
pub(super) struct Open {
    number: u64,
    link: Arc<SessionLink>,
    answered: bool,
}

impl Open {
    /// None when the worker has no number left.
    pub(super) fn register(module: &str, link: Arc<SessionLink>, patience: Duration) -> Option<Self> {
        let changed = Arc::new(Notify::new());
        let wake = changed.clone();
        link.on_change(move || wake.notify_waiters());
        let live = Live { module: module.into(), link: link.clone(), changed, patience };
        let number = table().insert(Arc::new(live))?;
        Some(Self { number, link, answered: false })
    }

    /// A bit pattern, so it may be negative.
    pub(super) fn number(&self) -> i64 {
        self.number as i64
    }

    /// The service answered: what it sent still goes to the client.
    pub(super) fn answered(mut self) {
        self.answered = true;
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        table().remove(self.number);
        if !self.answered {
            self.link.end();
        }
    }
}

/// The session of this number, only for the module that serves it.
fn find(asker: &str, number: &Value<'_>) -> Result<Arc<Live>, Answer> {
    let Value::Int(number) = *number else {
        return Err(failure(FAILED, "args", "the number of a session must be an INT"));
    };
    let found = table().get(number as u64).filter(|live| &*live.module == asker).cloned();
    found.ok_or_else(|| failure(REFUSED, "E_NOT_FOUND", "no session has this number: it ended"))
}

fn closed() -> Answer {
    failure(REFUSED, "E_SESSION_CLOSED", "the session is closed")
}

/// Runs `wait` on the network runtime. Cancelling the call aborts it.
fn later(runtime: Option<Handle>, switch: &Arc<Switch>, done: Completer, wait: impl Future<Output = Answer> + Send + 'static) {
    let Some(runtime) = runtime else {
        return done.answer(failure(FAILED, "unavailable", "the app is not running"));
    };
    // A dropped task drops the completer, which answers that the call was cancelled.
    let task = runtime.spawn(async move { done.answer(wait.await) });
    let abort = task.abort_handle();
    switch.arm(move || abort.abort());
}

/// `[session]` -> `[BOOL is text, BYTES]`, or NULL when the session is over.
pub(super) fn next(runtime: Option<Handle>, asker: &str, args: &Cell<'_>, switch: &Arc<Switch>, done: Completer) {
    let Value::List([number]) = args.get() else {
        return done.answer(failure(FAILED, "args", "engine.session_next takes [session]"));
    };
    let live = match find(asker, &number.get()) {
        Ok(live) => live,
        Err(refusal) => return done.answer(refusal),
    };
    if let Some(answer) = taken(live.link.receive()) {
        return done.answer(answer);
    }
    later(runtime, switch, done, async move {
        loop {
            // Listening before the look, so no change is missed.
            let changed = live.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(answer) = taken(live.link.receive()) {
                return answer;
            }
            changed.await;
        }
    });
}

fn taken(received: Received) -> Option<Answer> {
    let message = |text: bool, body: Bytes| {
        cell_answer(OK, Owned::List(vec![Owned::Bool(text), Owned::Bytes(body)]))
    };
    match received {
        Received::Message(Incoming::Text(body)) => Some(message(true, body)),
        Received::Message(Incoming::Bytes(body)) => Some(message(false, body)),
        Received::Message(Incoming::Data(_)) => Some(failure(FAILED, "session", "this session is typed")),
        Received::Closed => Some(cell_answer(OK, Owned::Null)),
        Received::Wait => None,
    }
}

/// `[session, BOOL is text, BYTES]` -> nothing. Waits while the client is slow, at
/// most the write timeout; then the session ends.
pub(super) fn send(runtime: Option<Handle>, asker: &str, args: &Cell<'_>, switch: &Arc<Switch>, done: Completer) {
    let usage = "engine.session_send takes [session, BOOL is text, BYTES]";
    let Value::List([number, is_text, body]) = args.get() else {
        return done.answer(failure(FAILED, "args", usage));
    };
    let (Value::Bool(is_text), Value::Bytes(body)) = (is_text.get(), body.get()) else {
        return done.answer(failure(FAILED, "args", usage));
    };
    let live = match find(asker, &number.get()) {
        Ok(live) => live,
        Err(refusal) => return done.answer(refusal),
    };
    if is_text && std::str::from_utf8(body).is_err() {
        return done.answer(failure(REFUSED, "E_VALIDATION", "a text message must be UTF-8. Send it as bytes."));
    }
    let body = Bytes::copy_from_slice(body);
    if let Some(answer) = pushed(&live.link, is_text, body.clone()) {
        return done.answer(answer);
    }
    later(runtime, switch, done, async move {
        let until = Instant::now() + live.patience;
        loop {
            let changed = live.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(answer) = pushed(&live.link, is_text, body.clone()) {
                return answer;
            }
            if timeout_at(until, changed).await.is_err() {
                live.link.close(1013);
                return closed();
            }
        }
    });
}

/// None: no room yet.
fn pushed(link: &SessionLink, is_text: bool, body: Bytes) -> Option<Answer> {
    let frame = match is_text {
        true => Frame::Text(body),
        false => Frame::Binary(body),
    };
    match link.send(frame) {
        Sent::Queued => Some(Answer::EMPTY),
        Sent::Full => None,
        Sent::Closed => Some(closed()),
        Sent::TooLarge => Some(failure(
            REFUSED,
            "E_TOO_LARGE",
            "the message is larger than [limits] session_send_bytes. Send smaller messages or raise the limit.",
        )),
    }
}

/// `[session, code]` -> nothing. What was sent before still goes out.
pub(super) fn close(asker: &str, args: &Cell<'_>, done: Completer) {
    let Value::List([number, code]) = args.get() else {
        return done.answer(failure(FAILED, "args", "engine.session_close takes [session, code]"));
    };
    let live = match find(asker, &number.get()) {
        Ok(live) => live,
        Err(refusal) => return done.answer(refusal),
    };
    let code = match code.get() {
        Value::Int(code) => u16::try_from(code).ok().filter(|code| allowed(*code)),
        _ => None,
    };
    let Some(code) = code else {
        return done.answer(failure(REFUSED, "E_VALIDATION", "close a session with 1000 or a code of 3000 to 4999"));
    };
    live.link.close(code);
    done.answer(Answer::EMPTY);
}

#[cfg(test)]
mod tests {
    use v2_runtime::SessionLimits;

    use super::*;

    #[test]
    fn a_number_belongs_to_one_module_and_dies_with_its_session() {
        let link = SessionLink::new(SessionLimits { send_messages: 1, send_bytes: 8 });
        let open = Open::register("echo", link, Duration::from_secs(1)).expect("room");
        let number = Value::Int(open.number());
        assert!(find("echo", &number).is_ok());
        assert!(find("other", &number).is_err());
        drop(open);
        assert!(find("echo", &number).is_err());
    }
}
