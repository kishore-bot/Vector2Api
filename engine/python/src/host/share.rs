//! `@query(share=True)`: equal reads that run at the same moment are computed
//! once. Nothing is kept after the run.
//!
//! Equal is: the same route, the same verified caller (tenant, user, account,
//! permissions) and the same checked values. The token, the roles and the limits
//! are looked at for every client before it joins.

use std::collections::HashMap;
use std::fmt::Write;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use futures_util::future::{FutureExt, Shared, WeakShared};
use http::{HeaderName, HeaderValue, StatusCode};
use v2_core::Response;
use v2_runtime::{Call, Reply};

use super::who::verified;

/// An answer that can be given to many.
#[derive(Clone)]
struct Told {
    status: StatusCode,
    headers: Vec<(HeaderName, HeaderValue)>,
    body: Bytes,
}

/// One computation, shared. It is dropped, and so cancelled, when the last one
/// that waits for it is gone.
type Computing = Pin<Box<dyn Future<Output = Told> + Send>>;
type Run = Shared<Computing>;
/// The computation of a key: its number, and it while somebody waits.
type Runs = HashMap<String, (u64, WeakShared<Computing>)>;

/// The computations that run now, for the shared routes of one app.
#[derive(Default)]
pub(super) struct Sharing {
    runs: Mutex<Runs>,
    next: AtomicU64,
    /// Counts the writes that have ended. It is part of the key, so a read that
    /// comes after a write never joins one that began before it.
    writes: AtomicU64,
}

/// Removes its entry when the computation ends or is cancelled.
struct Entry {
    sharing: Arc<Sharing>,
    key: String,
    number: u64,
}

impl Drop for Entry {
    fn drop(&mut self) {
        let mut runs = self.sharing.runs();
        // A newer computation may have taken the place.
        if runs.get(&self.key).is_some_and(|one| one.0 == self.number) {
            runs.remove(&self.key);
        }
    }
}

/// Counts a write when it ends, also when its client has left.
struct Written(Arc<Sharing>);

impl Drop for Written {
    fn drop(&mut self) {
        self.0.writes.fetch_add(1, Relaxed);
    }
}

impl Sharing {
    fn runs(&self) -> MutexGuard<'_, Runs> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn key(&self, route: usize, call: &Call) -> String {
        let mut key = format!("{route} {} {}", self.writes.load(Relaxed), call.depth);
        if let Some(who) = verified(call.identity.clone(), call.access.clone()) {
            let permissions: Vec<&str> = who.permissions().collect();
            let identity = &who.identity;
            // Debug escapes the texts, so no value can look like two.
            let _ = write!(
                key,
                " {:?} {:?} {permissions:?} {:?} {} {:?}",
                who.tenant(),
                who.user(),
                identity.cap(),
                identity.limited(),
                identity.account()
            );
        }
        let _ = write!(key, " {:?} {:?} {:?}", call.path, call.args, call.data);
        key
    }
}

/// The handler of a shared route: joins the computation that runs, or starts one.
pub(super) fn read(
    sharing: Arc<Sharing>,
    route: usize,
    operation: impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    let operation = Arc::new(operation);
    move |call, body| {
        let key = sharing.key(route, &call);
        let mut runs = sharing.runs();
        if let Some(run) = runs.get(&key).and_then(|one| one.1.upgrade()) {
            drop(runs);
            return waiting(run);
        }
        let number = sharing.next.fetch_add(1, Relaxed);
        let entry = Entry {
            sharing: sharing.clone(),
            key: key.clone(),
            number,
        };
        let operation = operation.clone();
        // It starts when it is first waited for, outside the lock.
        let run: Computing = Box::pin(async move {
            let _entry = entry;
            let response = match operation(call, body) {
                Reply::Now(response) => response,
                Reply::Later(response) => response.await,
            };
            Told {
                status: response.status,
                headers: response.headers,
                body: response.body,
            }
        });
        let run = run.shared();
        let old = match run.downgrade() {
            Some(weak) => runs.insert(key, (number, weak)),
            None => None,
        };
        drop(runs);
        drop(old);
        waiting(run)
    }
}

fn waiting(run: Run) -> Reply {
    Reply::Later(Box::pin(async move {
        let told = run.await;
        let mut response = Response::empty(told.status).body(told.body);
        response.headers = told.headers;
        response
    }))
}

/// The handler of a route that writes, in an app that shares reads.
pub(super) fn write(
    sharing: Arc<Sharing>,
    operation: impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    move |call, body| {
        let written = Written(sharing.clone());
        match operation(call, body) {
            Reply::Now(response) => Reply::Now(response),
            Reply::Later(response) => Reply::Later(Box::pin(async move {
                let _written = written;
                response.await
            })),
        }
    }
}
