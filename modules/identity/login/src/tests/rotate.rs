//! The change of the signing key: two workers on one store and one clock.

use std::time::Instant;

use super::helpers::{Rig, rig, run, second};
use crate::flows::rotate::{read, rotate};
use crate::rules::access::new_key;
use crate::services::command::{parse, run as command};
use crate::services::verify::judge;

const ACCESS: i64 = 900;

fn kid(token: &str) -> String {
    let head = crate::crypto::unb64(token.split('.').next().expect("head")).expect("base64");
    let head: serde_json::Value = serde_json::from_slice(&head).expect("json");
    head["kid"].as_str().expect("kid").to_owned()
}

fn accepts(rig: &Rig, token: &str) -> bool {
    judge(&rig.state, token, Instant::now()).is_ok()
}

fn published(rig: &Rig) -> usize {
    rig.state.signer.ring().published(rig.state.now()).count()
}

async fn token(rig: &Rig) -> String {
    rig.log_in("ann").await.access.expose().to_owned()
}

#[test]
fn the_new_key_is_published_first_signs_later_and_the_old_one_goes_with_its_tokens() {
    run(async {
        let key = new_key().expect("key");
        let a = rig(&[("key", key.expose().into())]);
        let b = second(&a, &[("key", key.expose().into())]);
        a.account("ann", &[]).await;
        let old = token(&a).await;

        rotate(&a.state, 100, false).await.expect("rotated");
        // Before the other worker read it: it goes on with the old key.
        assert_eq!(published(&b), 1);
        read(&b.state).await.expect("read");
        assert_eq!((published(&a), published(&b)), (2, 2), "published before it signs");
        assert_eq!(kid(&token(&a).await), kid(&old));
        assert_eq!(kid(&token(&b).await), kid(&old));

        a.pass(99);
        assert_eq!(kid(&token(&b).await), kid(&old), "not yet");
        a.pass(1);
        let new = token(&a).await;
        assert_ne!(kid(&new), kid(&old));
        assert_eq!(kid(&token(&b).await), kid(&new));
        assert!(accepts(&a, &new) && accepts(&b, &new));
        // The last token of the old key still counts at both.
        a.pass(ACCESS - 101);
        assert!(accepts(&a, &old) && accepts(&b, &old));

        // After the last one ended, with the clock skew, the old key is gone.
        a.pass(101 + 60);
        assert_eq!((published(&a), published(&b)), (1, 1));
        let ring = b.state.signer.ring();
        assert!(ring.checking(&kid(&old), a.state.now()).is_none(), "a leaked old key is worthless");
        // A worker that starts now reads the same.
        let c = second(&a, &[("key", key.expose().into())]);
        read(&c.state).await.expect("read");
        assert_eq!(kid(&token(&c).await), kid(&new));
        assert_eq!(published(&c), 1);
    });
}

#[test]
fn one_change_waits_at_a_time_and_old_rows_leave() {
    run(async {
        let a = rig(&[]);
        rotate(&a.state, 100, false).await.expect("first");
        assert!(rotate(&a.state, 100, false).await.unwrap_err().contains("waiting already"));
        a.pass(100);
        rotate(&a.state, 100, false).await.expect("second");
        a.pass(100 + ACCESS + 60);
        rotate(&a.state, 100, false).await.expect("third");
        let kept: Vec<i64> = a.store.data().signing.iter().map(|row| row.generation).collect();
        assert_eq!(kept, [2, 3], "the first is over");
        assert_eq!(published(&a), 2);
    });
}

#[test]
fn now_drops_every_older_key_at_once() {
    run(async {
        let a = rig(&[]);
        a.account("ann", &[]).await;
        let leaked = token(&a).await;
        rotate(&a.state, 100, false).await.expect("waiting");
        rotate(&a.state, 0, true).await.expect("now, also while one waits");
        assert!(!accepts(&a, &leaked));
        let new = token(&a).await;
        assert!(accepts(&a, &new));
        assert_eq!(published(&a), 1);
        // The one that waited never signs.
        a.pass(200);
        assert_eq!(kid(&token(&a).await), kid(&new));
    });
}

#[test]
fn a_row_that_was_changed_or_cannot_be_opened_is_an_error_not_an_old_key() {
    run(async {
        let a = rig(&[]);
        rotate(&a.state, 100, false).await.expect("rotated");
        let other = second(&a, &[("data", "ICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj8=".into())]);
        assert!(read(&other.state).await.unwrap_err().contains("login.data"));
        a.store.data().signing[0].starts -= 100;
        assert!(read(&a.state).await.is_err(), "the start is bound to the seal");
        a.store.data().signing[0].starts += 100;
        a.store.data().signing[0].alone = true;
        assert!(read(&a.state).await.is_err());
    });
}

#[test]
fn rotate_needs_login_data_and_the_words_are_checked() {
    run(async {
        let a = rig(&[("totp", false.into()), ("data", v2_sdk::Val::Null)]);
        let (code, text) = command(&a.state, &["rotate-key".into()]).await;
        assert!(code == 1 && text.contains("login.data"), "{text}");
    });
    let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(parse(&words("rotate-key")), Ok((330, false)));
    assert_eq!(parse(&words("rotate-key --now")), Ok((0, true)));
    assert_eq!(parse(&words("rotate-key --in 1h")), Ok((3600, false)));
    for bad in ["rotate-key --in 9s", "rotate-key --in 8d", "rotate-key --in", "rotate", "rotate-key --now --in 1h"] {
        assert!(parse(&words(bad)).is_err(), "{bad}");
    }
}
