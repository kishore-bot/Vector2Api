//! The pool: one `Host` for each origin, with a limit on the requests at once, one
//! shared HTTP/2 connection, and a short list of idle HTTP/1.1 connections.
//! No lock is held across an await.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::time::Instant;

use crate::error::{Error, Kind};
use crate::options::Options;
use crate::sender::Sender;
use crate::target::Target;

/// The connections and the request slots of one origin.
pub(crate) struct Host {
    permits: Arc<Semaphore>,
    keep: usize,
    idle_for: Duration,
    conns: Mutex<Conns>,
}

#[derive(Default)]
struct Conns {
    shared: Option<Sender>,
    idle: Vec<(Sender, Instant)>,
}

impl Host {
    fn new(options: &Options) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(options.max_per_host)),
            keep: options.max_idle_per_host,
            idle_for: options.idle,
            conns: Mutex::new(Conns::default()),
        }
    }

    /// The request slots. Each request holds one until its body has ended.
    pub(crate) fn permits(&self) -> Arc<Semaphore> {
        Arc::clone(&self.permits)
    }

    /// A connection that can take a request now, if the pool has one.
    pub(crate) fn take(&self) -> Option<Sender> {
        let mut conns = self.lock();
        if let Some(shared) = &conns.shared {
            if !shared.is_closed() {
                return shared.share();
            }
            conns.shared = None;
        }
        let now = Instant::now();
        let idle_for = self.idle_for;
        conns.idle.retain(|(sender, since)| !sender.is_closed() && now.duration_since(*since) < idle_for);
        conns.idle.pop().map(|(sender, _)| sender)
    }

    /// Keeps a new HTTP/2 connection for the next requests. HTTP/1.1 is kept by `give_back`.
    pub(crate) fn adopt(&self, sender: &Sender) {
        if let Some(shared) = sender.share() {
            self.lock().shared = Some(shared);
        }
    }

    /// An HTTP/1.1 connection whose body has ended. It is kept only when the pool has room.
    pub(crate) fn give_back(&self, sender: Sender) {
        if !sender.is_h1() || sender.is_closed() {
            return;
        }
        let mut conns = self.lock();
        if conns.idle.len() < self.keep {
            conns.idle.push((sender, Instant::now()));
        }
    }

    fn lock(&self) -> MutexGuard<'_, Conns> {
        // A panic while a connection is put away leaves the list valid, so a poisoned lock is used.
        self.conns.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The hosts of one client.
pub(crate) struct Pool {
    hosts: Mutex<HashMap<(bool, String, u16), Arc<Host>>>,
    max_hosts: usize,
    options: Options,
}

impl Pool {
    pub(crate) fn new(options: &Options) -> Self {
        Self { hosts: Mutex::new(HashMap::new()), max_hosts: options.max_hosts, options: options.clone() }
    }

    /// The host of a target. A new host beyond `max_hosts` is refused as busy.
    pub(crate) fn host(&self, target: &Target) -> Result<Arc<Host>, Error> {
        let key = (target.https, target.host.clone(), target.port);
        let mut hosts = self.hosts.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(host) = hosts.get(&key) {
            return Ok(Arc::clone(host));
        }
        if hosts.len() >= self.max_hosts {
            // Hosts that nobody uses now give their place; their idle connections close.
            // Only this map holds them then, so no request loses its connection.
            hosts.retain(|_, host| Arc::strong_count(host) > 1);
        }
        if hosts.len() >= self.max_hosts {
            return Err(Error::new(Kind::Busy, "the client talks to too many hosts at once"));
        }
        let host = Arc::new(Host::new(&self.options));
        hosts.insert(key, Arc::clone(&host));
        Ok(host)
    }
}
