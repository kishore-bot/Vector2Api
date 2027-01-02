#![cfg(not(loom))]

mod common;

use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use common::{block_on, counter};
use v2_flow::{Fault, Hub, Producer, Reader, Refused, SendError, Setting};

fn events(keys: usize) -> Hub<u8, u32> {
    Hub::new(Setting::default(), keys)
}

fn state() -> Hub<u8, u32> {
    Hub::new(Setting::default().latest().only_while_read(), 8)
}

#[test]
fn a_key_never_sees_another_keys_items() {
    let hub = events(8);
    let mut one = hub.join(&1).unwrap();
    let mut two = hub.join(&2).unwrap();
    hub.send(&2, 20).unwrap();
    hub.send(&1, 10).unwrap();
    assert_eq!(block_on(one.next()).unwrap().as_deref(), Some(&10));
    assert_eq!(block_on(two.next()).unwrap().as_deref(), Some(&20));
}

#[test]
fn a_channel_goes_with_its_last_reader_unless_it_keeps_items() {
    let hub = events(8);
    let reader = hub.join(&1).unwrap();
    assert_eq!(hub.keys(), 1);
    drop(reader);
    assert_eq!(hub.keys(), 0);
    hub.send(&1, 1).unwrap();
    assert_eq!(hub.keys(), 0);

    let kept: Hub<u8, u32> = Hub::new(Setting::default().keep(1), 8);
    kept.send(&1, 5).unwrap();
    let mut reader = kept.join(&1).unwrap();
    assert_eq!(block_on(reader.next()).unwrap().as_deref(), Some(&5));
    drop(reader);
    assert_eq!(kept.keys(), 1);
}

#[test]
fn the_key_unused_longest_goes_first_and_used_ones_never() {
    let hub: Hub<u8, u32> = Hub::new(Setting::default().keep(1), 2);
    hub.send(&1, 1).unwrap();
    hub.send(&2, 2).unwrap();
    hub.send(&3, 3).unwrap();
    assert_eq!(hub.keys(), 2);
    // 1 was thrown out: 2 and 3 still have their kept items. A key that had to be
    // made again would have nothing to give.
    let (_, waker) = counter();
    let mut context = Context::from_waker(&waker);
    let (mut two, mut three) = (hub.join(&2).unwrap(), hub.join(&3).unwrap());
    for (reader, item) in [(&mut two, 2), (&mut three, 3)] {
        let got = std::pin::pin!(reader.next()).poll(&mut context);
        assert!(matches!(&got, Poll::Ready(Ok(Some(found))) if **found == item), "kept item {item}");
    }
    assert_eq!(hub.join(&4).err(), Some(Refused::Keys(2)));
    assert_eq!(hub.send(&4, 4), Err(Refused::Keys(2)));
}

#[test]
fn one_producer_for_a_key_and_it_ends_with_the_last_reader() {
    let hub = state();
    let (mut first, producer) = hub.share(&1).unwrap();
    let mut producer = producer.unwrap();
    let (second, none) = hub.share(&1).unwrap();
    assert!(none.is_none());
    producer.send(1).unwrap();
    assert_eq!(block_on(first.next()).unwrap().as_deref(), Some(&1));
    let (woken, waker) = counter();
    assert!(
        producer
            .poll_ended(&mut Context::from_waker(&waker))
            .is_pending()
    );
    drop(first);
    assert_eq!(woken.get(), 0);
    drop(second);
    assert_eq!(woken.get(), 1);
    block_on(producer.ended());

    // No old value for the next first reader.
    let (mut again, producer) = hub.share(&1).unwrap();
    assert!(producer.is_some());
    assert!(
        again
            .poll_next(&mut Context::from_waker(&waker))
            .is_pending()
    );
}

#[test]
fn a_failed_producer_ends_its_readers_and_the_next_one_starts_again() {
    let hub = state();
    let (mut reader, producer) = hub.share(&1).unwrap();
    producer.unwrap().fail("broke".to_owned());
    assert!(matches!(block_on(reader.next()), Err(Fault::Failed(_))));
    assert!(hub.share(&1).unwrap().1.is_some());
}

#[test]
fn a_dropped_producer_is_a_fault() {
    let hub = state();
    let (mut reader, producer) = hub.share(&1).unwrap();
    drop(producer);
    assert_eq!(block_on(reader.next()), Err(Fault::Dropped));
}

#[test]
fn close_all_ends_every_reader_and_refuses_what_comes_later() {
    let hub = events(8);
    let mut reader = hub.join(&1).unwrap();
    hub.send(&1, 1).unwrap();
    hub.close_all();
    assert_eq!(block_on(reader.next()).unwrap().as_deref(), Some(&1));
    assert_eq!(block_on(reader.next()), Ok(None));
    assert_eq!(hub.join(&1).err(), Some(Refused::Closed));
}

/// Runs `act` when it is woken. As the waker of a producer it runs after the
/// last reader freed the channel and before the hub hears of it.
struct InTheGap<F>(F);

impl<F: Fn() + Send + Sync + 'static> Wake for InTheGap<F> {
    fn wake(self: Arc<Self>) {
        (self.0)();
    }
}

fn in_the_gap(producer: &mut Producer<u32>, act: impl Fn() + Send + Sync + 'static) {
    let waker = Waker::from(Arc::new(InTheGap(act)));
    assert!(
        producer
            .poll_ended(&mut Context::from_waker(&waker))
            .is_pending()
    );
}

type Joined = Option<(Reader<u32>, Option<Producer<u32>>)>;

#[test]
fn a_share_while_the_last_reader_leaves_gets_a_new_producer() {
    let hub = state();
    let (reader, producer) = hub.share(&1).unwrap();
    let mut producer = producer.unwrap();
    producer.send(1).unwrap();
    let joined: Arc<Mutex<Joined>> = Arc::default();
    let (other, into) = (hub.clone(), joined.clone());
    in_the_gap(&mut producer, move || {
        *into.lock().unwrap() = Some(other.share(&1).unwrap());
    });
    drop(reader);
    let (mut reader, made) = joined.lock().unwrap().take().unwrap();
    let mut made = made.expect("the old channel has ended");
    assert_eq!(producer.send(2), Err(SendError::Closed));
    made.send(2).unwrap();
    assert_eq!(block_on(reader.next()).unwrap().as_deref(), Some(&2));
    // The late report of the old channel leaves the new one alone.
    assert_eq!(hub.keys(), 1);
}

#[test]
fn a_send_while_the_last_reader_leaves_reaches_nobody_and_is_no_error() {
    let hub = state();
    let (reader, producer) = hub.share(&1).unwrap();
    let mut producer = producer.unwrap();
    let sent = Arc::new(Mutex::new(None));
    let (other, into) = (hub.clone(), sent.clone());
    in_the_gap(&mut producer, move || {
        *into.lock().unwrap() = Some(other.send(&1, 9));
    });
    drop(reader);
    assert_eq!(*sent.lock().unwrap(), Some(Ok(())));
    assert_eq!(hub.keys(), 0);
}
