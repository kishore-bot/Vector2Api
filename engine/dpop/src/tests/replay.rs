use std::sync::Arc;

use crate::{BUCKET, Class, LocalReplay, ReplayStore, SLOT, Seen, take};

fn hash(first: u8) -> [u8; 32] {
    let mut hash = [0; 32];
    hash[0] = first;
    hash
}

#[test]
fn a_proof_is_taken_once_until_it_is_too_old() {
    let store = LocalReplay::default();
    store.once(Class::Caller, &hash(1), 160, 100).unwrap();
    assert_eq!(store.once(Class::Caller, &hash(1), 160, 100), Err(Seen::Before));
    assert_eq!(store.once(Class::Caller, &hash(1), 160, 159), Err(Seen::Before));
    // After its end the age check of the proof refuses it, and the slot is free.
    store.once(Class::Caller, &hash(1), 260, 160).unwrap();
    store.once(Class::Caller, &hash(2), 160, 100).unwrap();
    // Each class has its own room.
    store.once(Class::Asking, &hash(2), 160, 100).unwrap();
}

#[test]
fn a_full_bucket_refuses_and_drops_no_live_proof() {
    let mut bucket = vec![0; BUCKET * SLOT];
    for at in 0..BUCKET {
        take(&mut bucket, &hash(at as u8 + 1), 160, 100).unwrap();
    }
    assert_eq!(take(&mut bucket, &hash(200), 160, 100), Err(Seen::Full));
    assert_eq!(take(&mut bucket, &hash(1), 160, 100), Err(Seen::Before));
    take(&mut bucket, &hash(200), 260, 160).unwrap();
}

#[test]
fn of_many_threads_with_one_proof_one_wins() {
    let store = Arc::new(LocalReplay::default());
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let store = Arc::clone(&store);
            std::thread::spawn(move || store.once(Class::Caller, &hash(7), 160, 100).is_ok())
        })
        .collect();
    let won = threads.into_iter().filter_map(|one| one.join().ok()).filter(|won| *won).count();
    assert_eq!(won, 1);
}
