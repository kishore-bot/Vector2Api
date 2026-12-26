#![cfg(not(loom))]

mod common;

use std::task::{Context, Poll};
use std::thread;

use common::{block_on, counter};
use v2_flow::{
    Fault, Got, Limits, MAX_ITEM, PipeReader, PipeSender, SendError, TrySendError, pipe,
};

fn small(items: usize, bytes: usize) -> (PipeSender<Vec<u8>, String>, PipeReader<Vec<u8>, String>) {
    pipe(Limits { items, bytes }, Vec::len)
}

#[test]
fn all_ready_items_come_as_one_block_then_the_end() {
    let (mut tx, mut rx) = small(8, 100);
    for n in 0..3u8 {
        tx.try_send(vec![n]).unwrap();
    }
    tx.finish();
    let mut out = Vec::new();
    assert_eq!(block_on(rx.block(64, &mut out)), Ok(Got::End));
    assert_eq!(out, [[0], [1], [2]]);
    assert_eq!(block_on(rx.next()), Ok(None));
}

#[test]
fn an_error_comes_after_the_items_and_only_once() {
    let (mut tx, mut rx) = small(8, 100);
    tx.try_send(vec![1]).unwrap();
    tx.fail("broke".to_owned());
    assert_eq!(block_on(rx.next()), Ok(Some(vec![1])));
    assert_eq!(block_on(rx.next()), Err(Fault::Failed("broke".to_owned())));
    assert_eq!(block_on(rx.next()), Ok(None));
}

#[test]
fn a_sender_that_goes_away_is_a_fault() {
    let (tx, mut rx) = small(8, 100);
    drop(tx);
    assert_eq!(block_on(rx.next()), Err(Fault::Dropped));
}

#[test]
fn a_full_pipe_holds_the_sender_until_the_reader_asks() {
    let (mut tx, mut rx) = small(2, 100);
    tx.try_send(vec![0]).unwrap();
    tx.try_send(vec![1]).unwrap();
    assert!(matches!(tx.try_send(vec![2]), Err(TrySendError::Full(_))));
    let (woken, waker) = counter();
    let mut item = Some(vec![2]);
    let mut cx = Context::from_waker(&waker);
    assert_eq!(tx.poll_send(&mut cx, &mut item), Poll::Pending);
    assert!(item.is_some());
    assert_eq!(block_on(rx.next()), Ok(Some(vec![0])));
    assert_eq!(woken.get(), 1);
    assert_eq!(tx.poll_send(&mut cx, &mut item), Poll::Ready(Ok(())));
}

#[test]
fn a_large_item_passes_alone_and_a_too_large_one_never() {
    let (mut tx, mut rx) = small(8, 4);
    tx.try_send(vec![0; 10]).unwrap();
    assert!(matches!(tx.try_send(vec![1]), Err(TrySendError::Full(_))));
    assert_eq!(block_on(rx.next()).unwrap().unwrap().len(), 10);
    let large = vec![0; MAX_ITEM + 1];
    assert_eq!(
        block_on(tx.send(large)),
        Err(SendError::TooLarge(MAX_ITEM + 1))
    );
}

#[test]
fn a_read_that_is_dropped_loses_nothing_and_the_newest_waker_is_woken() {
    let (mut tx, mut rx) = small(8, 100);
    let (first, first_waker) = counter();
    let (second, second_waker) = counter();
    assert!(
        rx.poll_next(&mut Context::from_waker(&first_waker))
            .is_pending()
    );
    assert!(
        rx.poll_next(&mut Context::from_waker(&second_waker))
            .is_pending()
    );
    tx.try_send(vec![7]).unwrap();
    assert_eq!((first.get(), second.get()), (0, 1));
    assert_eq!(block_on(rx.next()), Ok(Some(vec![7])));
}

#[test]
fn the_sender_sees_a_close_while_it_waits() {
    let (mut tx, rx) = small(1, 100);
    let mut watch = tx.close_watch().unwrap();
    assert!(tx.close_watch().is_none());
    tx.try_send(vec![0]).unwrap();
    let writer = thread::spawn(move || block_on(tx.send(vec![1])));
    let watcher = thread::spawn(move || block_on(watch.closed()));
    drop(rx);
    assert_eq!(writer.join().unwrap(), Err(SendError::Closed));
    watcher.join().unwrap();
}

#[test]
fn many_items_cross_two_threads_in_order() {
    let (mut tx, mut rx) = small(3, 100);
    let writer = thread::spawn(move || {
        for n in 0..10_000u32 {
            block_on(tx.send(n.to_le_bytes().to_vec())).unwrap();
        }
        tx.finish();
    });
    let mut all = Vec::new();
    while block_on(rx.block(8, &mut all)).unwrap() == Got::More {}
    writer.join().unwrap();
    assert_eq!(all.len(), 10_000);
    assert!(
        all.iter()
            .enumerate()
            .all(|(n, item)| *item == (n as u32).to_le_bytes())
    );
}
