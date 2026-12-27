//! `engine.open/1`: a stream route of the app as a flow for a module. It takes
//! `[number, handle, input]` like `engine.call/1`, and passes the same checks.
//!
//! The first item is the status (INT). After a status of 200 each item is one
//! item of the stream as JSON (BYTES). After any other status there is one more
//! item: the body of the refusal. A stream that breaks off fails the flow. The
//! next part is read only when a block is asked for, and closing the flow ends
//! the handler.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use bytes::{Bytes, BytesMut};
use v2_abi::{Answer, Cell, FAILED, OK};
use v2_core::limits::Permit;
use v2_core::{Error, Parts, Response};
use v2_loader::{DoorFlow, FlowDone, Owned, Switch, attach_handle, cell_answer, failure};
use v2_runtime::{App as Routes, Reply, Service};
use v2_security::AdaptivePermit;

use super::Engine;
use super::call::{Stop, ended};

/// The places a stream holds until it ends.
type Held = ([Option<Permit>; 3], Option<AdaptivePermit>, Permit);

/// Where a stream is.
enum State {
    /// The route has not answered. It must before `Instant`.
    Start(Reply, Instant),
    /// The stream runs; `rest` holds the start of a line.
    Running(Parts, BytesMut),
    /// A refusal, as the app answers it.
    Refused(Response),
}

struct Source {
    app: Arc<Routes>,
    state: State,
    /// Given back when the source is dropped.
    _held: Option<Held>,
}

/// The source while no ask works on it.
type Slot = Arc<Mutex<Option<Box<Source>>>>;

struct Stream {
    runtime: tokio::runtime::Handle,
    source: Slot,
    task: Mutex<Option<tokio::task::AbortHandle>>,
    /// The request that opened it has ended.
    dead: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Stream {
    fn kill(&self) {
        self.dead.store(true, Relaxed);
        if let Some(task) = lock(&self.task).take() {
            task.abort();
        }
        let gone = lock(&self.source).take();
        drop(gone);
    }
}

impl DoorFlow for Stream {
    fn next(&self, max: usize, done: FlowDone) {
        if self.dead.load(Relaxed) {
            return done.answer(ended());
        }
        let Some(mut source) = lock(&self.source).take() else {
            return done.answer(failure(FAILED, "stream", "the stream has ended"));
        };
        let slot = self.source.clone();
        let task = self.runtime.spawn(async move {
            match source.block(max).await {
                Ok((items, over)) => {
                    // Back before the answer, so the next ask finds it.
                    if !over {
                        *lock(&slot) = Some(source);
                    }
                    let block = vec![Owned::List(items), Owned::Bool(over)];
                    done.answer(cell_answer(OK, Owned::List(block)));
                }
                Err(answer) => done.answer(answer),
            }
        });
        *lock(&self.task) = Some(task.abort_handle());
        // A kill between the take and here found no task to stop.
        if self.dead.load(Relaxed) {
            self.kill();
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // A task that is aborted drops its source, and `done` says so.
        if let Some(task) = lock(&self.task).take() {
            task.abort();
        }
    }
}

impl Source {
    /// The next items, and whether they are the last ones.
    async fn block(&mut self, max: usize) -> Result<(Vec<Owned>, bool), Answer> {
        if let State::Running(parts, rest) = &mut self.state {
            return lines(parts, rest, max).await;
        }
        let state = std::mem::replace(&mut self.state, State::Refused(Response::from(Error::Internal)));
        let response = match state {
            State::Start(Reply::Now(response), _) | State::Refused(response) => response,
            State::Start(Reply::Later(work), until) => tokio::time::timeout_at(until.into(), work)
                .await
                .unwrap_or_else(|_| Response::from(Error::Deadline)),
            State::Running(..) => return Err(failure(FAILED, "stream", "the stream has ended")),
        };
        Ok(self.head(response))
    }

    /// The status, and for a stream that runs the rest is asked next.
    fn head(&mut self, mut response: Response) -> (Vec<Owned>, bool) {
        if response.status.is_client_error() || response.status.is_server_error() {
            response = self.app.format_error(response);
        }
        let status = Owned::Int(i64::from(response.status.as_u16()));
        match response.parts.take().filter(|_| response.status.is_success()) {
            Some(parts) => {
                self.state = State::Running(parts, BytesMut::from(&response.body[..]));
                (vec![status], false)
            }
            None => (vec![status, Owned::Bytes(response.body)], true),
        }
    }
}

/// The complete lines that are ready, `max` at most; else waits for the next part.
async fn lines(parts: &mut Parts, rest: &mut BytesMut, max: usize) -> Result<(Vec<Owned>, bool), Answer> {
    loop {
        let mut items = Vec::new();
        while items.len() < max
            && let Some(end) = rest.iter().position(|byte| *byte == b'\n')
        {
            let mut line: Bytes = rest.split_to(end + 1).freeze();
            line.truncate(end);
            if !line.is_empty() {
                items.push(Owned::Bytes(line));
            }
        }
        if !items.is_empty() {
            return Ok((items, false));
        }
        match parts.next().await {
            Some(Ok(part)) => rest.extend_from_slice(&part),
            Some(Err(_)) => return Err(failure(FAILED, "stream", "the stream broke off")),
            None => {
                let last = rest.split().freeze();
                let items = if last.is_empty() { Vec::new() } else { vec![Owned::Bytes(last)] };
                return Ok((items, true));
            }
        }
    }
}

impl Engine {
    pub(super) fn open_stream(&self, args: &Cell<'_>, switch: &Arc<Switch>) -> Result<Arc<dyn DoorFlow>, Answer> {
        let (Some(app), Some(runtime)) = (self.app(), self.runtime()) else {
            return Err(failure(FAILED, "unavailable", "the app is not running"));
        };
        let (state, held, handle) = match self.target(args) {
            Err(Stop::Call(answer)) => return Err(answer),
            Err(Stop::App(response)) => (State::Refused(response), None, None),
            Ok(target) => {
                // Attached before the handler starts, so none runs for a request that ended.
                if let Some(handle) = target.handle
                    && !attach_handle(handle, switch)
                {
                    return Err(ended());
                }
                // Only the way to the head of the answer has an end; a stream has none.
                let asked = target.holder.as_ref().and_then(|holder| holder.until);
                let until = asked.unwrap_or_else(|| Instant::now() + self.deadline());
                let admitted = match self.streams.enter() {
                    None => Err(Response::from(Error::Busy)),
                    Some(place) => app
                        .admit_inner_stream(target.index, target.identity(), || target.parts())
                        .map(|admitted| (admitted, place)),
                };
                match admitted {
                    Err(response) => (State::Refused(response), None, None),
                    Ok(((mut call, body), place)) => {
                        call.depth = target.depth() + 1;
                        let held = (std::mem::take(&mut call.permits), call.adaptive_permit.take(), place);
                        let _context = runtime.enter();
                        (State::Start(app.run(call, body), until), Some(held), target.handle)
                    }
                }
            }
        };
        let source = Box::new(Source { app, state, _held: held });
        let stream = Arc::new(Stream {
            runtime,
            source: Arc::new(Mutex::new(Some(source))),
            task: Mutex::default(),
            dead: AtomicBool::new(false),
        });
        if handle.is_some() {
            // It ends with the request that asks. A cancel that came already runs at once.
            let weak: Weak<Stream> = Arc::downgrade(&stream);
            switch.arm(move || {
                if let Some(stream) = weak.upgrade() {
                    stream.kill();
                }
            });
        }
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use std::task::Poll;

    use v2_core::Broken;

    use super::*;

    fn parts(mut given: Vec<Result<&'static str, Broken>>) -> Parts {
        given.reverse();
        Parts::new(Bytes::new(), move |_| {
            Poll::Ready(given.pop().map(|part| part.map(|text| Bytes::from_static(text.as_bytes()))))
        })
    }

    #[tokio::test]
    async fn each_line_is_one_item_and_a_block_holds_max_at_most() {
        let mut source = parts(vec![Ok("1\n2\n3"), Ok("4\n\n")]);
        let mut rest = BytesMut::new();
        let bytes = |text: &'static str| Owned::Bytes(Bytes::from_static(text.as_bytes()));
        let first = lines(&mut source, &mut rest, 1).await.unwrap_or_else(|_| panic!("a block"));
        assert_eq!(first, (vec![bytes("1")], false));
        let second = lines(&mut source, &mut rest, 8).await.unwrap_or_else(|_| panic!("a block"));
        assert_eq!(second, (vec![bytes("2")], false));
        let third = lines(&mut source, &mut rest, 8).await.unwrap_or_else(|_| panic!("a block"));
        assert_eq!(third, (vec![bytes("34")], false));
        let end = lines(&mut source, &mut rest, 8).await.unwrap_or_else(|_| panic!("a block"));
        assert_eq!(end, (Vec::new(), true));
    }

    #[tokio::test]
    async fn the_end_of_the_request_ends_a_running_stream() {
        let app = Arc::new(Routes::new(Vec::new()).expect("no routes"));
        let waits = Parts::new(Bytes::new(), |_| Poll::Pending);
        let state = State::Running(waits, BytesMut::new());
        let stream = Stream {
            runtime: tokio::runtime::Handle::current(),
            source: Arc::new(Mutex::new(Some(Box::new(Source { app, state, _held: None })))),
            task: Mutex::default(),
            dead: AtomicBool::new(false),
        };
        let (answered, answer) = tokio::sync::oneshot::channel();
        stream.next(8, FlowDone::new(|given| {
            let _ = answered.send(given.status);
        }));
        tokio::task::yield_now().await;
        stream.kill();
        assert_eq!(answer.await, Ok(v2_abi::CANCELLED));
        let (answered, answer) = tokio::sync::oneshot::channel();
        stream.next(8, FlowDone::new(|given| {
            let _ = answered.send(given.status);
        }));
        assert_eq!(answer.await, Ok(v2_abi::REFUSED));
    }

    #[tokio::test]
    async fn a_broken_stream_fails_and_never_ends_well() {
        let mut source = parts(vec![Ok("1\n"), Err(Broken)]);
        let mut rest = BytesMut::new();
        assert!(lines(&mut source, &mut rest, 8).await.is_ok());
        assert!(lines(&mut source, &mut rest, 8).await.is_err());
    }
}
