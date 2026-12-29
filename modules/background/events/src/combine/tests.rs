//! The combining itself, with a block that stands in for the transaction. Every
//! call of the block is one transaction.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use tokio::task::{JoinHandle, LocalSet, spawn_local, yield_now};
use tokio::time::sleep;
use v2_sdk::Error;

use super::Combiner;

/// The items of every block so far.
type Blocks = Rc<RefCell<Vec<Vec<u32>>>>;

fn busy() -> Error {
    Error::refused("E_UNAVAILABLE", "busy")
}

/// Ends `item`. Odd items lost their lease. A block with `bad` fails with `error`.
fn end(all: &Rc<Combiner<u32>>, blocks: &Blocks, item: u32, bad: u32, error: Error) -> JoinHandle<Result<bool, Error>> {
    let (all, blocks) = (Rc::clone(all), Rc::clone(blocks));
    spawn_local(async move {
        let block = async |items: &[u32]| {
            blocks.borrow_mut().push(items.to_vec());
            sleep(Duration::from_millis(5)).await;
            if items.contains(&bad) {
                return Err(error.clone());
            }
            Ok(items.iter().map(|item| item % 2 == 0).collect())
        };
        all.end(item, block).await
    })
}

async fn run<F: Future>(test: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(5), LocalSet::new().run_until(test)).await.expect("nothing hangs")
}

const NONE: u32 = u32::MAX;

#[tokio::test]
async fn many_ends_at_once_share_a_transaction_and_each_gets_its_own_answer() {
    run(async {
        let (all, blocks) = (Rc::new(Combiner::default()), Blocks::default());
        let ends: Vec<_> = (0..250).map(|item| end(&all, &blocks, item, NONE, busy())).collect();
        for (item, waiting) in ends.into_iter().enumerate() {
            assert_eq!(waiting.await.expect("runs"), Ok(item % 2 == 0));
        }
        let sizes: Vec<usize> = blocks.borrow().iter().map(Vec::len).collect();
        assert_eq!(sizes.iter().sum::<usize>(), 250);
        assert!(sizes.len() <= 4 && sizes.iter().all(|size| *size <= 100), "{sizes:?}");
        assert!(all.queue().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_bad_item_stops_only_itself() {
    run(async {
        let (all, blocks) = (Rc::new(Combiner::default()), Blocks::default());
        let other = Error::refused("E_CONFLICT", "no");
        let held = all.row.lock().await;
        let ends: Vec<_> = (0..5).map(|item| end(&all, &blocks, item, 2, other.clone())).collect();
        yield_now().await;
        drop(held);
        let mut answers = Vec::new();
        for waiting in ends {
            answers.push(waiting.await.expect("runs"));
        }
        assert_eq!(answers, [Ok(true), Ok(false), Err(other), Ok(false), Ok(true)]);
        assert_eq!(blocks.borrow().len(), 6);
    })
    .await;
}

#[tokio::test]
async fn a_busy_database_is_told_to_the_whole_block_and_nothing_is_run_again() {
    run(async {
        let (all, blocks) = (Rc::new(Combiner::default()), Blocks::default());
        let held = all.row.lock().await;
        let ends: Vec<_> = (0..5).map(|item| end(&all, &blocks, item, 2, busy())).collect();
        yield_now().await;
        drop(held);
        for waiting in ends {
            assert_eq!(waiting.await.expect("runs"), Err(busy()));
        }
        assert_eq!(blocks.borrow().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_database_that_gets_busy_one_by_one_is_not_asked_for_the_rest() {
    run(async {
        let all = Rc::new(Combiner::default());
        let calls = Rc::new(RefCell::new(0));
        let held = all.row.lock().await;
        let ends: Vec<_> = (0..5)
            .map(|item| {
                let (all, calls) = (Rc::clone(&all), Rc::clone(&calls));
                spawn_local(async move {
                    // The block of all fails, then item 0 goes, item 1 finds it busy.
                    let block = async |items: &[u32]| {
                        *calls.borrow_mut() += 1;
                        match items {
                            [0] => Ok(vec![true]),
                            [_] => Err(busy()),
                            _ => Err(Error::refused("E_CONFLICT", "no")),
                        }
                    };
                    all.end(item, block).await
                })
            })
            .collect();
        yield_now().await;
        drop(held);
        let mut answers = Vec::new();
        for waiting in ends {
            answers.push(waiting.await.expect("runs"));
        }
        assert_eq!(answers, [Ok(true), Err(busy()), Err(busy()), Err(busy()), Err(busy())]);
        assert_eq!(*calls.borrow(), 3);
    })
    .await;
}

#[tokio::test]
async fn a_stopped_holder_loses_no_item_and_a_caller_that_left_leaves_none() {
    run(async {
        let (all, blocks) = (Rc::new(Combiner::default()), Blocks::default());
        let held = all.row.lock().await;
        let mut ends: Vec<_> = (0..4).map(|item| end(&all, &blocks, item, NONE, busy())).collect();
        yield_now().await;
        // One leaves while it waits.
        ends.pop().expect("four").abort();
        yield_now().await;
        assert_eq!(all.queue().len(), 3);
        drop(held);
        while blocks.borrow().is_empty() {
            yield_now().await;
        }
        // The first one works for all three, and is stopped in the middle.
        ends.remove(0).abort();
        for waiting in ends {
            let error = waiting.await.expect("runs").expect_err("its block is gone");
            assert_eq!(error.code(), "E_UNAVAILABLE");
        }
        assert_eq!(*blocks.borrow(), [vec![0, 1, 2]]);
        assert!(all.queue().is_empty());
        assert_eq!(end(&all, &blocks, 4, NONE, busy()).await.expect("runs"), Ok(true));
    })
    .await;
}

#[tokio::test]
async fn a_stop_while_ends_wait_leaves_nothing_behind() {
    let (all, blocks) = (Rc::new(Combiner::default()), Blocks::default());
    let set = LocalSet::new();
    set.run_until(async {
        for item in 0..150 {
            drop(end(&all, &blocks, item, NONE, busy()));
        }
        while blocks.borrow().is_empty() {
            yield_now().await;
        }
    })
    .await;
    // The thread of the module ends: the holder and every waiter are dropped.
    drop(set);
    assert!(all.queue().is_empty());
    assert!(all.row.try_lock().is_ok());
}
