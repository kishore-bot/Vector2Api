//! The rules of one socket: what each message of the client means now. No
//! input or output here.

use std::collections::HashMap;

use super::message::Incoming;
use crate::run::request::Members;

const UNAUTHORIZED: u16 = 4401;
const ID_TAKEN: u16 = 4409;
const TOO_MANY_INITS: u16 = 4429;

pub(super) enum Act<H> {
    Nothing,
    Ack,
    Pong,
    Close(u16),
    /// `connection_init` carries a token.
    RefuseToken,
    /// One operation too many: an `error` for this id.
    Full(String),
    /// The client completed it: stop the operation of this handle.
    Stop(H),
    Start { id: String, seq: u64, payload: Members },
}

/// The operations that run, by the id of the client. `seq` tells an operation
/// from a later one with the same id.
pub(super) struct Book<H> {
    acked: bool,
    running: HashMap<String, (u64, Option<H>)>,
    seq: u64,
    most: usize,
}

impl<H> Book<H> {
    pub(super) fn new(most: usize) -> Self {
        Self { acked: false, running: HashMap::new(), seq: 0, most }
    }

    pub(super) fn acked(&self) -> bool {
        self.acked
    }

    pub(super) fn on(&mut self, incoming: Incoming) -> Act<H> {
        match incoming {
            Incoming::Init { .. } if self.acked => Act::Close(TOO_MANY_INITS),
            Incoming::Init { token: true } => Act::RefuseToken,
            Incoming::Init { token: false } => {
                self.acked = true;
                Act::Ack
            }
            Incoming::Ping => Act::Pong,
            Incoming::Pong => Act::Nothing,
            Incoming::Subscribe { .. } if !self.acked => Act::Close(UNAUTHORIZED),
            Incoming::Subscribe { id, .. } if self.running.contains_key(&id) => Act::Close(ID_TAKEN),
            Incoming::Subscribe { id, .. } if self.running.len() >= self.most => Act::Full(id),
            Incoming::Subscribe { id, payload } => {
                self.seq += 1;
                self.running.insert(id.clone(), (self.seq, None));
                Act::Start { id, seq: self.seq, payload }
            }
            // An id that is not known is ignored.
            Incoming::Complete { id } => match self.running.remove(&id) {
                Some((_, Some(handle))) => Act::Stop(handle),
                _ => Act::Nothing,
            },
        }
    }

    /// Keeps how the operation that was just started is stopped.
    pub(super) fn hold(&mut self, id: &str, handle: H) {
        if let Some(entry) = self.running.get_mut(id) {
            entry.1 = Some(handle);
        }
    }

    /// Frees the id of an operation that ended. False: the client completed it,
    /// so nothing more is said about it.
    pub(super) fn done(&mut self, id: &str, seq: u64) -> bool {
        let ours = self.running.get(id).is_some_and(|entry| entry.0 == seq);
        if ours {
            self.running.remove(id);
        }
        ours
    }
}
