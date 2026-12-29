#![cfg(not(loom))]

mod common;

use std::sync::Arc;
use std::task::Context;

use common::{block_on, counter};
use v2_flow::{Channel, Fault, Got, Refused, SendError, Setting};

fn channel(setting: Setting<u32>) -> Channel<u32> {
    Channel::new(setting)
}

#[test]
fn readers_share_each_item() {
    let bus = channel(Setting::default());
    let mut first = bus.subscribe().unwrap();
    let mut second = bus.subscribe().unwrap();
    bus.send(1).unwrap();
    let a = block_on(first.next()).unwrap().unwrap();
    let b = block_on(second.next()).unwrap().unwrap();
    assert!(Arc::ptr_eq(&a, &b));
}

#[test]
fn nothing_is_kept_without_a_reader_unless_asked() {
    let bus = channel(Setting::default());
    assert!(!bus.wanted());
    bus.send(1).unwrap();
    let mut late = bus.subscribe().unwrap();
    bus.close();
    assert_eq!(block_on(late.next()), Ok(None));

    let kept = channel(Setting::default().keep(2));
    for n in 0..5 {
        kept.send(n).unwrap();
    }
    let mut late = kept.subscribe().unwrap();
    kept.close();
    let mut out = Vec::new();
    assert_eq!(block_on(late.block(10, &mut out)), Ok(Got::End));
    assert_eq!(out.iter().map(|n| **n).collect::<Vec<_>>(), [3, 4]);
    assert_eq!(kept.send(5), Err(SendError::Closed));
    assert_eq!(kept.subscribe().err(), Some(Refused::Closed));
}

#[test]
fn a_slow_reader_loses_the_oldest_and_knows_how_many() {
    let bus = channel(Setting::default().buffer(3));
    let mut slow = bus.subscribe().unwrap();
    for n in 0..10 {
        bus.send(n).unwrap();
    }
    assert_eq!(block_on(slow.next()).unwrap().as_deref(), Some(&7));
    assert_eq!(slow.missed(), 7);
}

#[test]
fn a_waiting_reader_is_woken_once_until_it_asks_again() {
    let bus = channel(Setting::default());
    let mut reader = bus.subscribe().unwrap();
    let (woken, waker) = counter();
    let mut cx = Context::from_waker(&waker);
    assert!(reader.poll_next(&mut cx).is_pending());
    assert!(reader.poll_next(&mut cx).is_pending());
    bus.send(1).unwrap();
    bus.send(2).unwrap();
    assert_eq!(woken.get(), 1);
}

#[test]
fn latest_gives_the_newest_value_and_no_equal_one_twice() {
    let state = channel(Setting::default().latest());
    state.send(1).unwrap();
    let mut reader = state.subscribe().unwrap();
    assert_eq!(block_on(reader.next()).unwrap().as_deref(), Some(&1));
    let (woken, waker) = counter();
    assert!(
        reader
            .poll_next(&mut Context::from_waker(&waker))
            .is_pending()
    );
    state.send(1).unwrap();
    assert_eq!(woken.get(), 0);
    state.send(2).unwrap();
    state.send(1).unwrap();
    // Back to what the reader has: nothing to give.
    assert!(
        reader
            .poll_next(&mut Context::from_waker(&waker))
            .is_pending()
    );
    state.send(3).unwrap();
    assert_eq!(block_on(reader.next()).unwrap().as_deref(), Some(&3));
}

#[test]
fn the_limit_of_readers_holds() {
    let bus = channel(Setting::default().readers(1));
    let first = bus.subscribe().unwrap();
    assert_eq!(bus.subscribe().err(), Some(Refused::Readers(1)));
    drop(first);
    assert!(bus.subscribe().is_ok());
}

#[test]
fn an_error_reaches_each_reader_after_the_items() {
    let bus = channel(Setting::default());
    let mut readers = [bus.subscribe().unwrap(), bus.subscribe().unwrap()];
    bus.send(1).unwrap();
    bus.fail("broke".to_owned());
    for reader in &mut readers {
        assert_eq!(block_on(reader.next()).unwrap().as_deref(), Some(&1));
        let error = Fault::Failed(Arc::new("broke".to_owned()));
        assert_eq!(block_on(reader.next()), Err(error));
        assert_eq!(block_on(reader.next()), Ok(None));
    }
}

#[test]
fn the_end_comes_when_the_last_handle_is_dropped() {
    let bus = channel(Setting::default());
    let mut reader = bus.subscribe().unwrap();
    let other = bus.clone();
    drop(bus);
    other.send(1).unwrap();
    drop(other);
    assert_eq!(block_on(reader.next()).unwrap().as_deref(), Some(&1));
    assert_eq!(block_on(reader.next()), Ok(None));
}
