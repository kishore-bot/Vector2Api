//! The queue of one session. One message of the client waits at most, and what
//! the app sends is limited in messages and in bytes. Nothing here grows.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use v2_core::Parts;

use super::rule::Incoming;

/// The most that waits for a client.
#[derive(Debug, Clone, Copy)]
pub struct SessionLimits {
    pub send_messages: usize,
    pub send_bytes: usize,
}

/// One message to the client.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Text(Bytes),
    Binary(Bytes),
}

impl Frame {
    fn len(&self) -> usize {
        match self {
            Self::Text(bytes) | Self::Binary(bytes) => bytes.len(),
        }
    }
}

/// What the app gets when it asks for the next message.
#[derive(Debug)]
pub enum Received {
    Message(Incoming),
    /// The session is over.
    Closed,
    /// Nothing yet. The wake of `on_change` says when to ask again.
    Wait,
}

/// What became of a message of the app.
#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    Queued,
    /// No room. The wake of `on_change` says when to try again.
    Full,
    Closed,
    /// Larger than the whole buffer: it would never go.
    TooLarge,
}

/// What the network side has to do next.
pub enum SessionEvent {
    Send(Frame),
    /// The app gave a flow to the client.
    Follow(Parts),
    /// The app closes. Everything it sent has been handed out before.
    Close(u16),
    /// The app took the waiting message, so the socket may be read again.
    Taken,
}

#[derive(Default)]
struct State {
    incoming: Option<Incoming>,
    out: VecDeque<Frame>,
    out_bytes: usize,
    close: Option<u16>,
    ended: bool,
    follow: Option<Parts>,
    followed: bool,
    taken: bool,
    /// The app side waits for the wake.
    app_waits: bool,
    engine: Option<Waker>,
}

type Wake = Box<dyn Fn() + Send + Sync>;

pub struct SessionLink {
    state: Mutex<State>,
    wake: OnceLock<Wake>,
    over: OnceLock<Wake>,
    limits: SessionLimits,
}

impl fmt::Debug for SessionLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionLink").finish_non_exhaustive()
    }
}

impl SessionLink {
    #[must_use]
    pub fn new(limits: SessionLimits) -> Arc<Self> {
        Arc::new(Self { state: Mutex::default(), wake: OnceLock::new(), over: OnceLock::new(), limits })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake_engine(mut state: MutexGuard<'_, State>) {
        let engine = state.engine.take();
        drop(state);
        if let Some(engine) = engine {
            engine.wake();
        }
    }

    /// Outside the lock, and only when somebody waits.
    fn wake_app(&self, waits: bool) {
        if waits && let Some(wake) = self.wake.get() {
            wake();
        }
    }

    // The side of the app.

    /// How the app is told that it may go on. Set once, before the handler runs.
    pub fn on_change(&self, wake: impl Fn() + Send + Sync + 'static) {
        let _ = self.wake.set(Box::new(wake));
    }

    /// Runs once the network side is over: nothing of the session goes any more.
    /// It may run twice, when the session is over already.
    pub fn on_end(&self, over: impl Fn() + Send + Sync + 'static) {
        let _ = self.over.set(Box::new(over));
        if self.lock().ended {
            self.run_over();
        }
    }

    fn run_over(&self) {
        if let Some(over) = self.over.get() {
            over();
        }
    }

    pub fn receive(&self) -> Received {
        let mut state = self.lock();
        if let Some(message) = state.incoming.take() {
            state.taken = true;
            Self::wake_engine(state);
            return Received::Message(message);
        }
        if state.ended || state.close.is_some() {
            return Received::Closed;
        }
        state.app_waits = true;
        Received::Wait
    }

    /// Takes the message only when there is room for it.
    pub fn send(&self, frame: Frame) -> Sent {
        let size = frame.len();
        let mut state = self.lock();
        if state.ended || state.close.is_some() {
            return Sent::Closed;
        }
        if size > self.limits.send_bytes {
            return Sent::TooLarge;
        }
        if state.out.len() >= self.limits.send_messages
            || state.out_bytes + size > self.limits.send_bytes
        {
            state.app_waits = true;
            return Sent::Full;
        }
        state.out_bytes += size;
        state.out.push_back(frame);
        Self::wake_engine(state);
        Sent::Queued
    }

    /// The first code counts. What was sent before still goes out.
    pub fn close(&self, code: u16) {
        let mut state = self.lock();
        if state.ended {
            return;
        }
        state.close.get_or_insert(code);
        let waits = std::mem::take(&mut state.app_waits);
        Self::wake_engine(state);
        self.wake_app(waits);
    }

    /// One flow for each session. False: it has one already.
    pub fn follow(&self, flow: Parts) -> bool {
        let mut state = self.lock();
        if state.followed {
            return false;
        }
        state.followed = true;
        if !state.ended {
            state.follow = Some(flow);
            Self::wake_engine(state);
        }
        true
    }

    #[must_use]
    pub fn is_closed(&self) -> bool {
        let state = self.lock();
        state.ended || state.close.is_some()
    }

    // The side of the network.

    /// Whether the socket is read now: the place for a message is free.
    #[must_use]
    pub fn wants_input(&self) -> bool {
        self.lock().incoming.is_none()
    }

    pub fn deliver(&self, message: Incoming) {
        let mut state = self.lock();
        state.incoming = Some(message);
        let waits = std::mem::take(&mut state.app_waits);
        drop(state);
        self.wake_app(waits);
    }

    pub fn poll_event(&self, cx: &mut Context<'_>) -> Poll<SessionEvent> {
        let mut state = self.lock();
        if let Some(frame) = state.out.pop_front() {
            state.out_bytes -= frame.len();
            let waits = std::mem::take(&mut state.app_waits);
            drop(state);
            self.wake_app(waits);
            return Poll::Ready(SessionEvent::Send(frame));
        }
        if let Some(flow) = state.follow.take() {
            return Poll::Ready(SessionEvent::Follow(flow));
        }
        if let Some(code) = state.close {
            return Poll::Ready(SessionEvent::Close(code));
        }
        if std::mem::take(&mut state.taken) {
            return Poll::Ready(SessionEvent::Taken);
        }
        state.engine = Some(cx.waker().clone());
        Poll::Pending
    }

    /// What is left to send, after the handler has ended.
    pub fn pop(&self) -> Option<Frame> {
        let mut state = self.lock();
        let frame = state.out.pop_front()?;
        state.out_bytes -= frame.len();
        Some(frame)
    }

    /// The code that the app asked for.
    #[must_use]
    pub fn asked_code(&self) -> Option<u16> {
        self.lock().close
    }

    /// Nothing more goes either way: `async for` ends, and `send` fails.
    pub fn end(&self) {
        let mut state = self.lock();
        state.ended = true;
        state.out.clear();
        state.out_bytes = 0;
        // Outside the lock: a flow may lock what it reads.
        let flow = state.follow.take();
        let waits = std::mem::take(&mut state.app_waits);
        drop(state);
        drop(flow);
        self.run_over();
        self.wake_app(waits);
    }
}
