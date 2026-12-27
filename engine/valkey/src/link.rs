//! One connection that every command shares. A command never holds its caller
//! longer than the time limit. After a failure nothing is asked for a second,
//! then one caller tries again. One line in the log for each outage.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use redis::aio::{MultiplexedConnection, PubSub};
use redis::{AsyncConnectionConfig, Client, Cmd, FromRedisValue};
use tokio::sync::Notify;

/// How long nothing is asked after a failure.
const PAUSE: Duration = Duration::from_secs(1);
/// The most time of one connect; a command waits for its own limit only.
const CONNECT: Duration = Duration::from_secs(5);

/// Where the lines about an outage go.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct State {
    connection: Option<MultiplexedConnection>,
    connecting: bool,
    /// Not before this time, after a failure.
    again: Option<Instant>,
    down: bool,
}

struct Inner {
    client: Client,
    limit: Duration,
    log: Log,
    state: Mutex<State>,
    connected: Notify,
}

#[derive(Clone)]
pub struct Link(Arc<Inner>);

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn failed(&self, why: &str) {
        let first = {
            let mut state = self.state();
            state.connection = None;
            state.again = Some(Instant::now() + PAUSE);
            !std::mem::replace(&mut state.down, true)
        };
        if first {
            (self.log)(&format!("[cache] the Redis server {why}; going on without it until it answers again"));
        }
    }

    fn answered(&self) {
        let back = std::mem::replace(&mut self.state().down, false);
        if back {
            (self.log)("[cache] the Redis server answers again");
        }
    }

    async fn connect(self: Arc<Self>) {
        let timing = AsyncConnectionConfig::new()
            .set_connection_timeout(Some(CONNECT))
            .set_response_timeout(Some(self.limit));
        let made = self.client.get_multiplexed_async_connection_with_config(&timing).await;
        {
            let mut state = self.state();
            state.connecting = false;
            state.connection = made.as_ref().ok().cloned();
        }
        // The text of the library is left out: it may hold the address.
        if made.is_err() {
            self.failed("cannot be reached (check host, port, tls and the login)");
        }
        self.connected.notify_waiters();
    }
}

impl Link {
    #[must_use]
    pub fn new(client: Client, limit: Duration, log: Log) -> Self {
        Self(Arc::new(Inner { client, limit, log, state: Mutex::default(), connected: Notify::new() }))
    }

    /// The connection, or None while the server is taken to be away.
    async fn connection(&self) -> Option<MultiplexedConnection> {
        let inner = &self.0;
        let connected = inner.connected.notified();
        let mut connected = std::pin::pin!(connected);
        {
            let mut state = inner.state();
            if let Some(found) = &state.connection {
                return Some(found.clone());
            }
            if state.again.is_some_and(|at| Instant::now() < at) {
                return None;
            }
            // While one caller tries after an outage, the others do not wait.
            if state.connecting && state.down {
                return None;
            }
            connected.as_mut().enable();
            if !state.connecting {
                state.connecting = true;
                // Its own task: a short time limit must not end the connect.
                tokio::spawn(Arc::clone(inner).connect());
            }
        }
        tokio::time::timeout(inner.limit, connected).await.ok()?;
        inner.state().connection.clone()
    }

    /// Runs one command. None: the server is away, slow or refused it.
    pub async fn run<T: FromRedisValue>(&self, command: &Cmd) -> Option<T> {
        let mut connection = self.connection().await?;
        match tokio::time::timeout(self.0.limit, command.query_async::<T>(&mut connection)).await {
            Ok(Ok(value)) => {
                self.0.answered();
                Some(value)
            }
            Ok(Err(error)) if error.is_io_error() || error.is_connection_dropped() || error.is_timeout() => {
                self.0.failed("does not answer");
                None
            }
            Ok(Err(error)) => {
                // Only the code: the text of an error may hold a key.
                self.0.failed(&format!("refused a command ({})", error.code().unwrap_or("no code")));
                None
            }
            Err(_) => {
                self.0.failed("is too slow");
                None
            }
        }
    }

    /// A connection of its own that gets the messages of `channel`.
    pub async fn listen(&self, channel: &str) -> Option<PubSub> {
        let made = tokio::time::timeout(CONNECT, async {
            let mut pubsub = self.0.client.get_async_pubsub().await.ok()?;
            pubsub.subscribe(channel).await.ok()?;
            Some(pubsub)
        });
        made.await.ok().flatten()
    }
}
