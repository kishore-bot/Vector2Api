//! The pool of one entry: a fixed number of connections, a wait with a limit,
//! and a lease that gives a connection back without a trip when it is clean.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use v2_db::driver::Fault;

use crate::conn::Conn;
use crate::connector::Connector;
use crate::settings::Settings;

/// A connection lives this long, plus a random part up to `SPREAD`: a busy one is
/// else never closed, and keeps the buffers of its largest answer for ever.
const LIFE: Duration = Duration::from_secs(30 * 60);
const SPREAD: Duration = Duration::from_secs(5 * 60);

/// How long a new connection lives; `random` spreads them, so not all end at once.
pub(crate) fn life(random: u64) -> Duration {
    let spread = u64::try_from(SPREAD.as_millis()).unwrap_or(u64::MAX);
    LIFE + Duration::from_millis(random % spread)
}

/// A free connection stays this long at most. The 1.0.0 limit.
const IDLE: Duration = Duration::from_secs(300);

struct Shared {
    connector: Connector,
    permits: Arc<Semaphore>,
    /// Free connections with the time they went back, oldest first. The last one
    /// used is taken first.
    idle: Mutex<Vec<(Conn, Instant)>>,
    /// The most that stay idle: the size of the pool.
    size: usize,
    wait: Duration,
}

impl Shared {
    fn idle(&self) -> MutexGuard<'_, Vec<(Conn, Instant)>> {
        // A panic while the list is locked leaves it valid, so a poisoned lock is used.
        self.idle.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The connections of one entry.
pub struct Pool {
    shared: Arc<Shared>,
}

impl Pool {
    /// # Errors
    /// The certificates of the entry cannot be read.
    pub fn new(settings: &Settings) -> Result<Self, String> {
        Self::open(settings, false)
    }

    pub(crate) fn read_only(settings: &Settings) -> Result<Self, String> {
        Self::open(settings, true)
    }

    fn open(settings: &Settings, read_only: bool) -> Result<Self, String> {
        let size = usize::try_from(settings.pool).unwrap_or(usize::MAX);
        Ok(Self {
            shared: Arc::new(Shared {
                connector: Connector::new(settings, read_only)?,
                permits: Arc::new(Semaphore::new(size)),
                idle: Mutex::new(Vec::with_capacity(size)),
                size,
                wait: settings.wait,
            }),
        })
    }

    /// How long a request may wait for a connection.
    pub(crate) fn wait(&self) -> Duration {
        self.shared.wait
    }

    /// A connection of its own, outside the limit of the pool: for the flush of `lock=`.
    pub(crate) async fn connect(&self) -> Result<Conn, Fault> {
        self.shared.connector.connect().await.map_err(Fault::Unavailable)
    }

    /// A connection for one request or transaction. Waits at most the `wait` limit.
    ///
    /// # Errors
    /// No connection in time, or the server cannot be reached.
    pub async fn lease(&self) -> Result<Lease, Fault> {
        let permits = self.shared.permits.clone();
        let permit = match permits.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => tokio::time::timeout(self.shared.wait, permits.acquire_owned())
                .await
                .map_err(|_| Fault::Unavailable("no free connection in time".into()))?
                .map_err(|_| Fault::Broken("the pool is closed".into()))?,
        };
        // Connections that stayed idle too long are taken out here, and closed beside
        // the request: a lost one takes its whole time limit.
        let now = Instant::now();
        let stale: Vec<Conn> = {
            let mut idle = self.shared.idle();
            let old = idle.partition_point(|(_, since)| *since + IDLE <= now);
            idle.drain(..old).map(|(conn, _)| conn).collect()
        };
        // Never more than the pool holds, and each ends within its limits.
        for conn in stale {
            tokio::spawn(conn.stop());
        }
        let taken = loop {
            let next = self.shared.idle().pop();
            match next {
                Some((conn, _)) if conn.is_open() && !conn.past_life() => break conn,
                // Dropped, it says goodbye by itself.
                Some(_) => continue,
                None => break self.shared.connector.connect().await.map_err(Fault::Unavailable)?,
            }
        };
        Ok(Lease {
            conn: Some(taken),
            permit: Some(permit),
            shared: self.shared.clone(),
            dirty: false,
        })
    }
}

/// A connection in use. It must end with `release` (after its transaction is
/// over) or `discard`. Dropped any other way, it is closed, so the server rolls
/// back what it had and no one else gets the connection.
pub struct Lease {
    conn: Option<Conn>,
    permit: Option<OwnedSemaphorePermit>,
    shared: Arc<Shared>,
    /// Set only by a plain session (migration): it may change session settings,
    /// so it is reset before it is used again. Statements from an `Op` never set it.
    dirty: bool,
}

impl Lease {
    /// The connection. A lease holds one until it ends, so this is always there.
    pub(crate) fn conn(&mut self) -> &mut Conn {
        self.conn
            .as_mut()
            .unwrap_or_else(|| unreachable!("a lease holds its connection until it ends"))
    }

    /// Marks the session as changed: the next release resets it.
    pub(crate) fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Gives the connection back when it can be used again. A clean connection
    /// goes back without any trip to the server.
    pub async fn release(mut self) {
        self.release_ref().await;
    }

    /// Closes the connection. For a failure that leaves the connection unknown.
    pub async fn discard(mut self) {
        self.discard_ref().await;
    }

    pub(crate) async fn release_ref(&mut self) {
        let Some(conn) = self.conn.take() else { return };
        let clean = if self.dirty {
            conn.reset().await.is_ok()
        } else {
            true
        };
        if conn.past_life() {
            // Dropped, it says goodbye by itself: nothing runs on it now.
            return;
        }
        let kept = {
            let mut idle = self.shared.idle();
            if clean && idle.len() < self.shared.size {
                idle.push((conn, Instant::now()));
                None
            } else {
                Some(conn)
            }
        };
        if let Some(conn) = kept {
            self.close(conn);
        }
    }

    pub(crate) async fn discard_ref(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.close(conn);
        }
    }

    /// Closes beside the request. The place in the pool is free when it is closed.
    fn close(&mut self, conn: Conn) {
        match self.permit.take() {
            Some(permit) => detach(conn, permit, close_conn),
            None => drop(tokio::spawn(conn.stop())),
        }
    }
}

type Closing<T> = fn(T) -> Pin<Box<dyn Future<Output = ()> + Send>>;

/// Closes a connection that was dropped without an end. The permit moves into
/// the closing task, so the pool never holds more connections than its size.
/// Outside a runtime there is nothing to await: the connection is dropped, and
/// its socket closes with it.
fn detach<T: Send + 'static>(value: T, permit: OwnedSemaphorePermit, close: Closing<T>) {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            handle.spawn(async move {
                close(value).await;
                drop(permit);
            });
        }
        Err(_) => {
            drop(value);
            drop(permit);
        }
    }
}

fn close_conn(conn: Conn) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(conn.stop())
}

impl Drop for Lease {
    fn drop(&mut self) {
        match (self.conn.take(), self.permit.take()) {
            (Some(conn), Some(permit)) => detach(conn, permit, close_conn),
            (None, Some(permit)) => drop(permit),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close_number(_: u32) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async {})
    }

    #[test]
    fn a_life_is_30_minutes_and_at_most_5_more() {
        assert_eq!(life(0), Duration::from_secs(1800));
        assert_eq!(life(299_999), Duration::from_millis(1_800_000 + 299_999));
        assert_eq!(life(300_000), Duration::from_secs(1800));
        assert!(life(u64::MAX) < Duration::from_secs(2100));
    }

    /// `VECTOR_TEST_PG` names a server, as for the tests in `tests/`.
    #[tokio::test]
    #[ignore = "needs VECTOR_TEST_PG"]
    async fn a_connection_past_its_life_is_not_used_again() {
        let text = std::env::var("VECTOR_TEST_PG").expect("settings");
        let mut pairs: Vec<(String, String)> = text
            .split_whitespace()
            .filter_map(|part| part.split_once('='))
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect();
        pairs.retain(|(name, _)| name != "pool");
        pairs.push(("pool".into(), "1".into()));
        let pool = Pool::new(&Settings::parse("", &pairs).expect("an entry")).expect("a pool");
        async fn number(lease: &mut Lease) -> i64 {
            let found = lease.conn().run("SELECT pg_backend_pid()::bigint", &[]).await.expect("a number");
            v2_db::driver::Rows::get(&found, 0, 0).map(|datum| match datum {
                v2_db::datum::Datum::Int(value) => value,
                other => panic!("not a number: {other:?}"),
            }).expect("a cell")
        }
        let mut lease = pool.lease().await.expect("a connection");
        let first = number(&mut lease).await;
        lease.release().await;
        let mut lease = pool.lease().await.expect("the same");
        assert_eq!(number(&mut lease).await, first);
        // Over in the middle of a lease: it stays until it is given back.
        lease.conn().end_at(Instant::now());
        assert_eq!(number(&mut lease).await, first);
        lease.release().await;
        assert_eq!(pool.shared.idle().len(), 0);
        let mut lease = pool.lease().await.expect("a new one");
        let second = number(&mut lease).await;
        assert_ne!(second, first);
        // Over while it is free: it is not taken.
        lease.conn().end_at(Instant::now() + Duration::from_millis(20));
        lease.release().await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        let mut lease = pool.lease().await.expect("another");
        assert_ne!(number(&mut lease).await, second);
    }

    /// A way to the server that can be lost: connections stay open, new ones are
    /// taken too, and nothing more goes through any of them.
    struct Way {
        port: u16,
        epoch: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Way {
        fn to(server: String) -> Self {
            use std::io::{Read, Write};
            use std::net::{TcpListener, TcpStream};
            use std::sync::atomic::{AtomicUsize, Ordering};
            let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
            let port = listener.local_addr().expect("an address").port();
            let epoch = Arc::new(AtomicUsize::new(0));
            let now = epoch.clone();
            std::thread::spawn(move || {
                for client in listener.incoming().flatten() {
                    let upstream = TcpStream::connect(&server).expect("the server");
                    // A connection made after the loss is dead from its start.
                    let born = 0;
                    let pairs = [
                        (client.try_clone().expect("a socket"), upstream.try_clone().expect("a socket")),
                        (upstream, client),
                    ];
                    for (mut from, mut to) in pairs {
                        let now = now.clone();
                        std::thread::spawn(move || {
                            let mut held = [0_u8; 4096];
                            while let Ok(count @ 1..) = from.read(&mut held) {
                                if now.load(Ordering::SeqCst) == born && to.write_all(&held[..count]).is_err() {
                                    break;
                                }
                            }
                            // A lost connection says nothing, also not that it ended.
                            if now.load(Ordering::SeqCst) == born {
                                let _ = to.shutdown(std::net::Shutdown::Write);
                            } else {
                                std::thread::park_timeout(Duration::from_secs(60));
                            }
                        });
                    }
                }
            });
            Self { port, epoch }
        }

        fn lose(&self) {
            self.epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// A pool of two whose connections go through a [`Way`].
    fn pool_on_a_way() -> (Pool, Way) {
        let text = std::env::var("VECTOR_TEST_PG").expect("settings");
        let mut pairs: Vec<(String, String)> = text
            .split_whitespace()
            .filter_map(|part| part.split_once('='))
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect();
        let named = |pairs: &[(String, String)], name: &str| {
            pairs.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone()).expect("host and port")
        };
        let way = Way::to(format!("{}:{}", named(&pairs, "host"), named(&pairs, "port")));
        pairs.retain(|(name, _)| !matches!(name.as_str(), "pool" | "host" | "port"));
        for (name, value) in [("pool", "2".into()), ("host", "127.0.0.1".into()), ("port", way.port.to_string())] {
            pairs.push((name.into(), value));
        }
        (Pool::new(&Settings::parse("", &pairs).expect("an entry")).expect("a pool"), way)
    }

    /// The time that closing may take from a request.
    const AT_ONCE: Duration = Duration::from_secs(1);

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs VECTOR_TEST_PG"]
    async fn idle_connections_that_close_slowly_do_not_hold_the_request_that_finds_them() {
        let (pool, _way) = pool_on_a_way();
        let mut first = pool.lease().await.expect("one");
        let second = pool.lease().await.expect("two");
        first.conn().never_ends();
        first.release().await;
        second.release().await;
        // The first is too old; the second is taken, so no new one is made.
        let old = Instant::now().checked_sub(IDLE + Duration::from_secs(1)).expect("a time");
        pool.shared.idle()[0].1 = old;
        let asked = Instant::now();
        let lease = pool.lease().await.expect("the second");
        assert!(asked.elapsed() < AT_ONCE, "{:?}", asked.elapsed());
        drop(lease);
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs VECTOR_TEST_PG"]
    async fn a_connection_is_closed_outside_the_request_and_keeps_its_place_until_then() {
        let (pool, _way) = pool_on_a_way();
        let mut lease = pool.lease().await.expect("one");
        lease.conn().never_ends();
        let asked = Instant::now();
        lease.discard().await;
        assert!(asked.elapsed() < AT_ONCE, "{:?}", asked.elapsed());
        assert_eq!(pool.shared.permits.available_permits(), 1, "the place is taken until the close ends");
        tokio::time::sleep(crate::conn::STOP_TIMEOUT + AT_ONCE).await;
        assert_eq!(pool.shared.permits.available_permits(), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs VECTOR_TEST_PG"]
    async fn a_rollback_on_a_lost_connection_ends_in_time() {
        let (pool, way) = pool_on_a_way();
        let mut lease = pool.lease().await.expect("one");
        lease.conn().batch("BEGIN").await.expect("begins");
        way.lose();
        let limit = crate::conn::STOP_TIMEOUT + AT_ONCE;
        let ended = tokio::time::timeout(limit, crate::tx::end(&mut lease, "ROLLBACK")).await;
        assert!(matches!(ended, Ok(Err(_))), "{ended:?}");
    }

    #[test]
    fn detach_outside_a_runtime_does_not_panic() {
        let semaphore = Arc::new(Semaphore::new(1));
        let permit = semaphore.clone().try_acquire_owned().expect("a permit");
        detach(7_u32, permit, close_number);
        // The permit was dropped there, so it is free again.
        assert_eq!(semaphore.available_permits(), 1);
    }

    #[tokio::test]
    async fn the_permit_stays_until_the_closing_task_ends() {
        let semaphore = Arc::new(Semaphore::new(1));
        let permit = semaphore.clone().try_acquire_owned().expect("a permit");
        detach(7_u32, permit, close_number);
        // Inside a runtime the close runs in a task: the permit is still held here.
        assert_eq!(semaphore.available_permits(), 0);
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(semaphore.available_permits(), 1);
    }
}
