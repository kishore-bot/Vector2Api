//! The table of the engine: what it gets, and that a failed read never renews it.

use std::cell::RefCell;
use std::time::Duration;

use super::memory::*;
use crate::code::MANAGE;
use crate::leave::forget_here;
use crate::refresh::{Renewal, Snapshot, Table};
use crate::store::{Step, now};

#[derive(Default)]
struct Engine {
    /// "replace" or "keep", and for how long.
    calls: RefCell<Vec<(&'static str, Duration)>>,
    last: RefCell<Snapshot>,
}

impl Table for Engine {
    fn replace(&self, fresh: Duration, snapshot: Snapshot) -> Step<'_, ()> {
        self.calls.borrow_mut().push(("replace", fresh));
        *self.last.borrow_mut() = snapshot;
        Box::pin(async { Ok(()) })
    }

    fn keep(&self, fresh: Duration) -> Step<'_, ()> {
        self.calls.borrow_mut().push(("keep", fresh));
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn it_reads_only_after_a_change_and_never_renews_when_it_cannot_read() {
    let (store, engine, renewal, code) = (two_admins().await, Engine::default(), Renewal::default(), code());
    renewal.renew(&code, &store, &engine).await.expect("read");
    renewal.renew(&code, &store, &engine).await.expect("same");
    store.data.lock().await.number += 1;
    renewal.renew(&code, &store, &engine).await.expect("changed");
    let words: Vec<&str> = engine.calls.borrow().iter().map(|call| call.0).collect();
    assert_eq!(words, ["replace", "keep", "replace"]);
    assert!(engine.calls.borrow().iter().all(|call| call.1 <= 2 * code.refresh));
    store.down.set(true);
    assert!(renewal.renew(&code, &store, &engine).await.is_err());
    assert_eq!(engine.calls.borrow().len(), 3, "a table that cannot be read was renewed");
    // A change of this worker that cannot be read back ends the old table.
    assert!(renewal.changed(&code, &store, &engine).await.is_err());
    assert_eq!(engine.calls.borrow().last(), Some(&("keep", Duration::ZERO)));
}

#[tokio::test]
async fn a_user_who_is_forgotten_has_no_role_in_this_worker_at_once() {
    let (store, engine, renewal, code) = (two_admins().await, Engine::default(), Renewal::default(), code());
    renewal.renew(&code, &store, &engine).await.expect("read");
    let holds = |user: &str| engine.last.borrow().members.iter().any(|one| one.user == user);
    forget_here(&store, &renewal, &code, &engine, "acme", "ann", None).await.expect("gone");
    assert!(!holds("ann"), "ann keeps the role until the next refresh");
    // In a transaction of the caller nothing is committed yet: it is not read.
    let calls = engine.calls.borrow().len();
    forget_here(&store, &renewal, &code, &engine, "acme", "bob", Some(1)).await.expect("gone");
    assert_eq!(engine.calls.borrow().len(), calls);
}

#[tokio::test]
async fn the_engine_gets_only_what_counts() {
    let store = Memory::default();
    store.role("acme", "auditor", &[READ, "orders:gone"]).await;
    store.role("acme", "writer", &[MANAGE]).await;
    store.member("acme", "ann", "auditor", false).await;
    store.member("acme", "bob", "writer", false).await;
    store.member("acme", "cid", "writer", true).await;
    store.member("acme", "dee", "was-removed", true).await;
    store.member("beta", "eve", "auditor", false).await;
    let engine = Engine::default();
    Renewal::default().renew(&code(), &store, &engine).await.expect("read");
    let made = engine.last.borrow();
    let found: Vec<(&str, Vec<String>, Vec<String>)> = made
        .members
        .iter()
        .map(|one| (one.user.as_str(), made.sets[one.set].clone(), one.roles.clone()))
        .collect();
    assert_eq!(found, [("ann", text(&[READ]), text(&[])), ("cid", text(&[WRITE]), text(&["writer"]))]);
}

#[tokio::test]
async fn a_membership_leaves_the_table_when_its_time_is_over() {
    let (store, engine, renewal, code) = (two_admins().await, Engine::default(), Renewal::default(), code());
    store.member_until("acme", "tim", "writer", true, Some(now() + 60_000)).await;
    renewal.renew(&code, &store, &engine).await.expect("read");
    assert_eq!(engine.last.borrow().members.len(), 3);
    // It is read again at that moment, not after the whole `refresh`.
    let pause = renewal.pause(code.refresh).await;
    assert!(pause <= Duration::from_millis(60), "{pause:?}");
    tokio::time::sleep(pause + Duration::from_millis(5)).await;
    renewal.renew(&code, &store, &engine).await.expect("read again");
    assert_eq!(engine.last.borrow().members.len(), 2);
    assert_eq!(renewal.pause(code.refresh).await, code.refresh);
}

#[tokio::test]
async fn a_change_of_this_worker_wakes_the_sleep() {
    let (store, engine, renewal, code) = (two_admins().await, Engine::default(), Renewal::default(), code());
    renewal.renew(&code, &store, &engine).await.expect("read");
    let from = tokio::time::Instant::now();
    tokio::join!(renewal.sleep(code.refresh), async {
        store.member_until("acme", "tim", "writer", true, Some(now() + 60_000)).await;
        renewal.changed(&code, &store, &engine).await.expect("read");
    });
    assert!(from.elapsed() < code.refresh / 2, "{:?}", from.elapsed());
}
