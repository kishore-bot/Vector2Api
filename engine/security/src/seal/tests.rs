use v2_schema::base64url;

use super::{MAX_SEALED, open, seal};

const KEY: &[u8] = b"a secret of thirty two characters!";
const OTHER: &[u8] = b"another secret, also long enough..";
const NOW: u64 = 1_800_000_000;
const WEEK: u64 = 7 * 86_400;

fn sealed() -> String {
    seal(KEY, "__Host-s-cart", NOW, NOW + WEEK, br#"{"items":[1]}"#).unwrap()
}

fn read(text: &str) -> Option<Vec<u8>> {
    open(&[KEY], "__Host-s-cart", text.as_bytes(), NOW, WEEK)
}

#[test]
fn what_was_sealed_opens_and_shows_nothing() {
    let text = sealed();
    assert_eq!(read(&text), Some(br#"{"items":[1]}"#.to_vec()));
    let raw = base64url::decode(&text).unwrap();
    assert!(!raw.windows(5).any(|part| part == b"items"));
    // Each cookie has random bytes of its own.
    assert_ne!(text, sealed());
}

#[test]
fn a_changed_byte_at_any_place_gives_nothing() {
    let raw = base64url::decode(&sealed()).unwrap();
    for at in 0..raw.len() {
        let mut forged = raw.clone();
        forged[at] ^= 1;
        let mut text = Vec::new();
        base64url::encode_into(&mut text, &forged);
        assert_eq!(read(std::str::from_utf8(&text).unwrap()), None, "byte {at}");
    }
}

#[test]
fn keys_names_and_times_must_fit() {
    let text = sealed();
    let ask = |keys: &[&[u8]], name, now, age| open(keys, name, text.as_bytes(), now, age);
    assert!(ask(&[OTHER], "__Host-s-cart", NOW, WEEK).is_none());
    // The previous key opens what it sealed.
    assert!(ask(&[OTHER, KEY], "__Host-s-cart", NOW, WEEK).is_some());
    assert!(ask(&[KEY], "__Host-s-user", NOW, WEEK).is_none());
    assert!(ask(&[KEY], "__Host-s-cart", NOW + WEEK - 1, WEEK).is_some());
    assert!(ask(&[KEY], "__Host-s-cart", NOW + WEEK, WEEK).is_none());
    // The age of today wins when it is shorter, not when it is longer.
    assert!(ask(&[KEY], "__Host-s-cart", NOW + 60, 60).is_none());
    assert!(ask(&[KEY], "__Host-s-cart", NOW + WEEK, 2 * WEEK).is_none());
    // Saved far in the future is not believed.
    assert!(ask(&[KEY], "__Host-s-cart", NOW - 301, WEEK).is_none());
}

#[test]
fn cut_off_huge_and_other_texts_give_nothing() {
    let text = sealed();
    for end in 0..text.len() {
        assert_eq!(read(&text[..end]), None, "cut at {end}");
    }
    for bad in ["", "A", "not a cookie", "====", "AQ"] {
        assert_eq!(read(bad), None, "{bad}");
    }
    assert_eq!(read(&"A".repeat(MAX_SEALED + 1)), None);
    assert_eq!(read(&"A".repeat(1 << 20)), None);
}
