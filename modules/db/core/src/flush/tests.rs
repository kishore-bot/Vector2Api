//! The flush struct with a stand-in for the database.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, yield_now};

use super::Flusher;
use crate::driver::Fault;

/// Flushes that wait until the test lets one end; `fail` is the number of one that fails.
#[derive(Default)]
struct Disk {
    all: Flusher,
    runs: AtomicUsize,
    go: Option<Semaphore>,
    fail: usize,
}

fn disk(fail: usize) -> Arc<Disk> {
    Arc::new(Disk { go: Some(Semaphore::new(0)), fail, ..Disk::default() })
}

fn waiter(disk: &Arc<Disk>) -> JoinHandle<Result<u64, Fault>> {
    let disk = Arc::clone(disk);
    tokio::spawn(async move {
        disk.all
            .covered(async || {
                let run = disk.runs.fetch_add(1, Ordering::SeqCst) + 1;
                disk.go.as_ref().expect("gate").acquire().await.expect("open").forget();
                if run == disk.fail { Err(Fault::Contended("broken disk".into())) } else { Ok(0) }
            })
            .await
    })
}

async fn settle() {
    for _ in 0..20 {
        yield_now().await;
    }
}

fn let_one_end(disk: &Disk) {
    disk.go.as_ref().expect("gate").add_permits(1);
}

#[tokio::test]
async fn a_running_flush_does_not_count_and_all_later_ones_share_the_next() {
    let disk = disk(0);
    let first = waiter(&disk);
    settle().await;
    let later: Vec<_> = (0..10).map(|_| waiter(&disk)).collect();
    settle().await;
    let_one_end(&disk);
    first.await.expect("joins").expect("flushed");
    settle().await;
    assert!(later.iter().all(|one| !one.is_finished()), "the first flush began before them");
    let_one_end(&disk);
    for one in later {
        one.await.expect("joins").expect("flushed");
    }
    assert_eq!(disk.runs.load(Ordering::SeqCst), 2);
    assert_eq!(disk.all.count(), 2);
}

#[tokio::test]
async fn a_leader_that_leaves_loses_nobody() {
    let disk = disk(0);
    let leader = waiter(&disk);
    settle().await;
    let (second, third) = (waiter(&disk), waiter(&disk));
    settle().await;
    leader.abort();
    assert!(leader.await.is_err());
    settle().await;
    assert_eq!(disk.runs.load(Ordering::SeqCst), 2, "a new flush runs for those who wait");
    let_one_end(&disk);
    second.await.expect("joins").expect("flushed");
    third.await.expect("joins").expect("flushed");
}

#[tokio::test]
async fn a_failed_flush_reaches_those_who_waited_for_it_and_no_others() {
    let disk = disk(2);
    let first = waiter(&disk);
    settle().await;
    let served: Vec<_> = (0..3).map(|_| waiter(&disk)).collect();
    settle().await;
    let_one_end(&disk);
    first.await.expect("joins").expect("the first flush was fine");
    settle().await;
    let later = waiter(&disk);
    settle().await;
    let_one_end(&disk);
    for one in served {
        // Never `Contended`: that would run a committed command again.
        assert!(matches!(one.await.expect("joins"), Err(Fault::Unavailable(_))));
    }
    settle().await;
    let_one_end(&disk);
    later.await.expect("joins").expect("its own flush was fine");
    assert_eq!(disk.runs.load(Ordering::SeqCst), 3);
}
