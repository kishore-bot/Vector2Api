//! The sweep of the idle transactions rolls them back side by side, so a few lost
//! connections do not hold it one after another.

mod common;

use std::pin::pin;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::*;
use v2_db::db::{Db, Limits};
use v2_db::retry::NoPause;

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
