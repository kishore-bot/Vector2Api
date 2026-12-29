//! `lock=` with an early lock, against the stand-in: what waits for the flush,
//! and what a caller hears when the flush fails.

mod common;

use std::pin::pin;
use std::sync::atomic::Ordering;

use common::{Fake, open, poll_once, quiet};
use v2_db::datum::Datum;
use v2_db::db::Db;
use v2_db::driver::Fault;
use v2_db::failure::Failure;
use v2_db::plan::Step;
use v2_db::retry::NoPause;
use v2_db::rules::Rights;

const NOTE: v2_db::model::ModelId = v2_db::model::ModelId(2);

fn db(early: bool) -> (Fake, Db<Fake, NoPause>) {
    let fake = Fake::default();
    fake.0.early.store(early, Ordering::SeqCst);
    fake.reads(1);
    let get = Step::Get { model: NOTE, key: common::arg(0), wheres: Vec::new(), lock: false };
    let db = open(fake.clone(), &[quiet("look", vec![get])]).expect("opens");
    (fake, db)
}

/// The direct way: `db.run_locked/1`.
async fn direct(db: &Db<Fake, NoPause>) -> Result<(), Failure> {
    let args = [Datum::Int(1)];
    db.run_routed(0, None, None, 1_000, &args, true, &Rights::Absent, false, Some(7)).await.map(drop)
}

/// The way of Python: begin, one call, end.
async fn python(db: &Db<Fake, NoPause>, commit: bool) -> Result<(), Failure> {
    let tx = db.begin_locked(7).await?;
    db.run(0, Some(tx), None, 1_000, &[Datum::Int(1)], true).await?;
    db.end(tx, commit).await
}

fn count(of: &std::sync::atomic::AtomicUsize) -> usize {
    of.load(Ordering::SeqCst)
}

fn unsure(done: Result<(), Failure>) -> bool {
    matches!(done, Err(Failure::Fault(Fault::Unavailable(_))))
}

fn fail_flush(fake: &Fake) {
    // `Contended` would run again: a commit that is done must not.
    *fake.0.fail_flush.lock().expect("slot") = Some(Fault::Contended("disk".into()));
}

#[tokio::test]
async fn every_end_of_an_early_lock_waits_for_a_flush() {
    let (fake, db) = db(true);
    direct(&db).await.expect("direct");
    python(&db, true).await.expect("commit");
    python(&db, false).await.expect("rollback");
    assert_eq!((count(&fake.0.commits), count(&fake.0.rollbacks), count(&fake.0.flushes)), (2, 1, 3));
    // A refusal rests on what was read, so it waits too.
    fake.reads(0);
    assert!(matches!(direct(&db).await, Err(Failure::Refused(_) | Failure::Fault(_))));
    assert_eq!(count(&fake.0.flushes), 4);
}

#[tokio::test]
async fn a_failed_flush_is_unsure_and_nothing_runs_again() {
    let (fake, db) = db(true);
    fail_flush(&fake);
    assert!(unsure(direct(&db).await));
    assert_eq!(count(&fake.0.commits), 1, "not run again");
    fail_flush(&fake);
    assert!(unsure(python(&db, true).await));
    fail_flush(&fake);
    assert!(unsure(python(&db, false).await));
    // A refusal that could not be confirmed is not told as a refusal.
    fake.reads(0);
    fail_flush(&fake);
    assert!(unsure(direct(&db).await));
}

#[tokio::test]
async fn a_server_that_started_again_confirms_nothing() {
    let (fake, db) = db(true);
    fake.0.crashes.store(true, Ordering::SeqCst);
    assert!(unsure(direct(&db).await));
    assert!(unsure(python(&db, true).await));
    assert!(unsure(python(&db, false).await));
    fake.reads(0);
    assert!(unsure(direct(&db).await));
    assert_eq!(count(&fake.0.commits), 2, "nothing runs again");
}

#[tokio::test]
async fn a_lost_commit_stays_the_error_of_the_commit() {
    let (fake, db) = db(true);
    *fake.0.fail_commit.lock().expect("slot") = Some(Fault::Broken("lost".into()));
    assert!(matches!(python(&db, true).await, Err(Failure::Fault(Fault::Broken(_)))));
}

#[tokio::test]
async fn the_lock_is_free_while_the_disk_works() {
    let (fake, db) = db(true);
    fake.0.hold_flush.store(true, Ordering::SeqCst);
    let mut first = pin!(direct(&db));
    assert!(poll_once(first.as_mut()).is_pending(), "it waits for the flush");
    assert_eq!((count(&fake.0.commits), count(&fake.0.flushes)), (1, 1));
    // Both places of the line are free again.
    let one = db.begin_locked(7).await.expect("one");
    let two = db.begin_locked(7).await.expect("two");
    first.await.expect("flushed");
    fake.0.hold_flush.store(false, Ordering::SeqCst);
    db.end(one, false).await.expect("end");
    db.end(two, false).await.expect("end");
}

#[tokio::test]
async fn the_disk_way_flushes_nothing() {
    let (fake, db) = db(false);
    direct(&db).await.expect("direct");
    python(&db, true).await.expect("commit");
    python(&db, false).await.expect("rollback");
    assert_eq!((count(&fake.0.commits), count(&fake.0.flushes)), (2, 0));
}
