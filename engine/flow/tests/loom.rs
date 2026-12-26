//! Every order of the threads, for lost wake-ups: a reader or sender that is
//! not woken makes loom report a deadlock.
//!
//! `RUSTFLAGS="--cfg loom" cargo test -p v2-flow --test loom --release`

#![cfg(loom)]

use loom::future::block_on;
use loom::thread;
use v2_flow::{Channel, Got, Hub, Limits, SendError, Setting, pipe};

#[test]
fn pipe_passes_all_items_through_one_place() {
    loom::model(|| {
        let (mut tx, mut rx) = pipe::<u8, ()>(
            Limits {
                items: 1,
                bytes: 16,
            },
            |_| 1,
        );
        let writer = thread::spawn(move || {
            block_on(tx.send(1)).unwrap();
            block_on(tx.send(2)).unwrap();
            tx.finish();
        });
        let mut all = Vec::new();
        while block_on(rx.block(8, &mut all)).unwrap() == Got::More {}
        assert_eq!(all, [1, 2]);
        writer.join().unwrap();
    });
}

#[test]
fn pipe_close_wakes_a_waiting_sender_and_watch() {
    loom::model(|| {
        let (mut tx, rx) = pipe::<u8, ()>(
            Limits {
                items: 1,
                bytes: 16,
            },
            |_| 1,
        );
        let mut watch = tx.close_watch().unwrap();
        tx.try_send(1).unwrap();
        let writer =
            thread::spawn(move || assert_eq!(block_on(tx.send(2)), Err(SendError::Closed)));
        let watcher = thread::spawn(move || block_on(watch.closed()));
        drop(rx);
        writer.join().unwrap();
        watcher.join().unwrap();
    });
}

#[test]
fn channel_send_and_close_wake_a_reader() {
    loom::model(|| {
        let bus: Channel<u8, ()> = Channel::new(Setting::default());
        let mut reader = bus.subscribe().unwrap();
        let sender = bus.clone();
        let writer = thread::spawn(move || {
            sender.send(1).unwrap();
            sender.close();
        });
        assert_eq!(block_on(reader.next()).unwrap().as_deref(), Some(&1));
        assert_eq!(block_on(reader.next()), Ok(None));
        writer.join().unwrap();
    });
}

#[test]
fn channel_reader_joins_at_one_place() {
    loom::model(|| {
        let bus: Channel<u8, ()> = Channel::new(Setting::default().keep(8));
        let sender = bus.clone();
        let writer = thread::spawn(move || {
            sender.send(1).unwrap();
            sender.send(2).unwrap();
            sender.close();
        });
        if let Ok(mut reader) = bus.subscribe() {
            let mut got = Vec::new();
            while let Some(item) = block_on(reader.next()).unwrap() {
                got.push(*item);
            }
            assert_eq!(got, [1, 2]);
        }
        writer.join().unwrap();
    });
}

#[test]
fn hub_join_after_the_last_reader_left_still_gets_items() {
    loom::model(|| {
        let hub: Hub<u8, u8, ()> = Hub::new(Setting::default(), 4);
        let old = hub.join(&1).unwrap();
        let leaving = thread::spawn(move || drop(old));
        let mut new = hub.join(&1).unwrap();
        hub.send(&1, 7).unwrap();
        assert_eq!(block_on(new.next()).unwrap().as_deref(), Some(&7));
        leaving.join().unwrap();
    });
}

#[test]
fn hub_producer_is_woken_when_the_last_reader_leaves() {
    loom::model(|| {
        let hub: Hub<u8, u8, ()> = Hub::new(Setting::default().latest().only_while_read(), 4);
        let (reader, producer) = hub.share(&1).unwrap();
        let mut producer = producer.unwrap();
        let task = thread::spawn(move || block_on(producer.ended()));
        drop(reader);
        task.join().unwrap();
        assert_eq!(hub.keys(), 0);
    });
}

#[test]
fn hub_share_while_the_last_reader_leaves_ends_with_a_value() {
    loom::model(|| {
        let hub: Hub<u8, u8, ()> = Hub::new(Setting::default().latest().only_while_read(), 4);
        let (old, producer) = hub.share(&1).unwrap();
        let mut producer = producer.unwrap();
        producer.send(5).unwrap();
        let leaving = thread::spawn(move || drop(old));
        let (mut new, mut made) = hub.share(&1).unwrap();
        // A new producer computes the value. Without one it must be there
        // already: the old producer does not compute again for a joiner.
        if let Some(made) = &mut made {
            made.send(5).unwrap();
        }
        assert_eq!(block_on(new.next()).unwrap().as_deref(), Some(&5));
        leaving.join().unwrap();
        drop((producer, made));
    });
}
