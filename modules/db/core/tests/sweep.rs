//! The sweeps: of idle transactions, side by side, so a few lost connections do
//! not hold it one after another; of old `once` keys, again while the database is busy.

mod common;

use std::pin::pin;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::*;
use v2_db::db::{Db, Limits};
use v2_db::model::{Catalog, Kind};
use v2_db::retry::NoPause;
use v2_db::sweep_once::ONCE_TABLE;

#[test]
fn lost_rollbacks_run_side_by_side_and_no_more_than_a_fixed_number_at_once() {
    for (open, at_once) in [(3, 3), (40, 16)] {
        let fake = Fake::default();
        let limits = Limits { idle: Duration::from_millis(300), ..Limits::default() };
        let db = Db::new(fake.clone(), NoPause, catalog(), &[], limits).expect("opens");
        for _ in 0..open {
            block_on(db.begin(true)).expect("begins");
        }
        std::thread::sleep(Duration::from_millis(400));
        fake.0.lost_rollbacks.store(true, Ordering::SeqCst);
        let mut sweep = pin!(db.sweep());
        // A set of futures gives way now and then, so it is polled a few times.
        for _ in 0..20 {
            assert!(poll_once(sweep.as_mut()).is_pending());
        }
        assert_eq!(fake.rollbacks(), at_once, "{open} idle");
        fake.0.lost_rollbacks.store(false, Ordering::SeqCst);
        block_on(sweep);
        assert_eq!((fake.rollbacks(), db.open_transactions()), (open, 0));
    }
}

/// The catalog with the table of `@command(once=True)`.
fn with_once() -> Catalog {
    let mut catalog = catalog();
    // The plainest table: no tenant, no version, no soft delete.
    let mut model = catalog.models[2].clone();
    model.name = "IdempotencyKey".into();
    model.table = ONCE_TABLE.into();
    let names = ["tenant_id", "user_id", "route", "digest", "token", "answer", "made"];
    let mut fields = vec![field("id", Kind::Text)];
    fields.extend(names.map(|name| field(name, Kind::Text)));
    model.fields = fields;
    catalog.models.push(model);
    catalog
}

/// A busy database must not cost a whole period: the sweep tries again, with an end.
#[test]
fn the_sweep_of_old_keys_tries_again_while_the_database_is_busy_and_gives_up_in_the_end() {
    let open = || {
        let fake = Fake::default();
        fake.reads(1);
        let db = Db::new(fake.clone(), NoPause, with_once(), &[], Limits::default()).expect("opens");
        (fake, db)
    };
    // Busy for the first statements, then free.
    let (fake, db) = open();
    fake.contended(3);
    assert_eq!(block_on(db.sweep_once(1_000_000_000, 500)).expect("swept"), 1);
    // Always busy: a fixed number of tries, then the fault.
    let (fake_busy, db) = open();
    fake_busy.contended(1_000);
    assert!(block_on(db.sweep_once(1_000_000_000, 500)).is_err());
    assert_eq!(fake_busy.statements().len(), 5);
    assert!(fake.statements().len() > 3);
}
