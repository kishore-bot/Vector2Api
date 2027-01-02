//! What one instance keeps: nothing until `remote.start/1`, then the services,
//! the certificates and the calls that wait.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use v2_sdk::{Error, Host};

use crate::flow_table::FlowTable;
use crate::identity::Identity;
use crate::pool::Peer;
use crate::settings::Config;

/// Calls of other services that the app has not taken yet.
const WAITING: usize = 1024;

/// One call of another service, verified, for the app to run.
pub struct Job {
    pub id: u64,
    pub contract: String,
    pub method: String,
    pub tag: String,
    pub tenant: String,
    pub user: String,
    pub permissions: Vec<String>,
    pub left_ms: u64,
    pub depth: u8,
    /// A `@command`.
    pub writes: bool,
    pub body: Vec<u8>,
    pub trace: String,
    /// How long a flow may give no item. 0 for a call.
    pub idle_ms: u64,
}

pub enum Item {
    Call(Box<Job>),
    Flow(Box<Job>),
    /// The peer stopped waiting.
    Cancel(u64),
}

/// The code (empty when it went well), the message and the body.
pub struct Outcome {
    pub code: String,
    pub message: String,
    pub body: Vec<u8>,
}

/// Everything that `remote.start/1` fixes.
pub struct Running {
    pub identity: Identity,
    /// The other services, by name.
    pub peers: HashMap<String, Arc<Peer>>,
    /// The contracts that this service gives and asks, as described by the app.
    pub contracts: Value,
    /// `Access(roles=..., rules=...)` as text: the same in every service.
    pub access: String,
    /// `(peer, contract)`: a feature of the peer names the feature in `needs`.
    pub allowed: HashSet<(String, String)>,
    pub queue: mpsc::Sender<Item>,
    pub taken: tokio::sync::Mutex<mpsc::Receiver<Item>>,
    /// The flows that this service gives.
    pub flows: FlowTable,
    /// Flows whose reader left and calls whose peer left. No bound of its own:
    /// each one that was taken in is named once at most.
    pub cancels: mpsc::UnboundedSender<u64>,
    pub cancelled: tokio::sync::Mutex<mpsc::UnboundedReceiver<u64>>,
    answers: Mutex<HashMap<u64, oneshot::Sender<Outcome>>>,
    /// Nonces of commands that are still valid.
    nonces: Mutex<Nonces>,
    /// Calls in flight, by peer.
    inflight: Mutex<HashMap<String, usize>>,
    next: AtomicU64,
}

pub struct State {
    pub config: Config,
    /// For the log: what a client must not see goes there.
    pub host: Host,
    /// Shared with the listener.
    pub running: Arc<OnceLock<Running>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    pub fn new(config: Config, host: Host) -> Self {
        Self {
            config,
            host,
            running: Arc::default(),
        }
    }

    pub fn running(&self) -> Result<&Running, Error> {
        let missing = || Error::failed("not_started", "remote.start was not called: is [shape] kind \"services\"?");
        self.running.get().ok_or_else(missing)
    }
}

#[derive(Default)]
pub(crate) struct Nonces {
    /// Each with its end.
    seen: HashMap<String, u64>,
    pruned: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Once {
    First,
    Again,
    /// Too many are still valid to remember one more.
    Full,
}

impl Nonces {
    pub(crate) fn take(&mut self, nonce: &str, until: u64, now: u64) -> Once {
        const MOST: usize = 200_000;
        if now >= self.pruned + 1_000 {
            self.pruned = now;
            // The same allowance as the check of the time, so none is forgotten early.
            self.seen.retain(|_, end| *end + crate::statement::SKEW_MS >= now);
        }
        if self.seen.contains_key(nonce) {
            return Once::Again;
        }
        if self.seen.len() >= MOST {
            return Once::Full;
        }
        self.seen.insert(nonce.into(), until);
        Once::First
    }
}

/// A place among the calls of one peer.
pub struct Seat<'a> {
    running: &'a Running,
    peer: String,
}

impl Drop for Seat<'_> {
    fn drop(&mut self) {
        if let Some(count) = lock(&self.running.inflight).get_mut(&self.peer) {
            *count = count.saturating_sub(1);
        }
    }
}

impl Running {
    pub fn new(
        identity: Identity,
        peers: HashMap<String, Arc<Peer>>,
        contracts: Value,
        access: String,
        allowed: HashSet<(String, String)>,
    ) -> Self {
        let (queue, taken) = mpsc::channel(WAITING);
        let (cancels, cancelled) = mpsc::unbounded_channel();
        Self {
            identity,
            peers,
            contracts,
            access,
            allowed,
            queue,
            taken: tokio::sync::Mutex::new(taken),
            flows: FlowTable::default(),
            cancels,
            cancelled: tokio::sync::Mutex::new(cancelled),
            answers: Mutex::default(),
            nonces: Mutex::default(),
            inflight: Mutex::default(),
            next: AtomicU64::new(1),
        }
    }

    pub fn id(&self) -> u64 {
        self.next.fetch_add(1, Relaxed)
    }

    /// Whether the statement of a command is used for the first time.
    pub fn use_once(&self, nonce: &str, until: u64, now: u64) -> Once {
        lock(&self.nonces).take(nonce, until, now)
    }

    pub fn seat(&self, peer: &str, most: usize) -> Option<Seat<'_>> {
        let mut inflight = lock(&self.inflight);
        let count = inflight.entry(peer.into()).or_default();
        if *count >= most {
            return None;
        }
        *count += 1;
        Some(Seat {
            running: self,
            peer: peer.into(),
        })
    }

    pub fn wait_for(&self, id: u64) -> oneshot::Receiver<Outcome> {
        let (sender, receiver) = oneshot::channel();
        lock(&self.answers).insert(id, sender);
        receiver
    }

    /// Gives the answer of the app to who waits, if somebody still does.
    pub fn answer(&self, id: u64, outcome: Outcome) {
        if let Some(sender) = lock(&self.answers).remove(&id) {
            let _ = sender.send(outcome);
        }
    }

    /// Whether the call was still waiting.
    pub fn forget(&self, id: u64) -> bool {
        lock(&self.answers).remove(&id).is_some()
    }
}
