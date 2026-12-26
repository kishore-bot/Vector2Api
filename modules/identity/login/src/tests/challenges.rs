//! One address with very many passkey challenges.

use super::helpers::{Rig, rig, run};
use crate::flows::passkeys::{self, Challenge, MOST_PER_ADDRESS};
use crate::flows::sign_up::take;
use crate::store::Purpose;

async fn ask(rig: &Rig, address: &str) -> Challenge {
    passkeys::login_options(&rig.state, Some(address)).await.expect("challenge")
}

async fn works(rig: &Rig, challenge: &Challenge) -> bool {
    take(&rig.state, &challenge.challenge, Purpose::Login).await.expect("asked").is_some()
}

#[test]
fn an_address_replaces_its_own_oldest_and_hurts_nobody() {
    run(async {
        let rig = rig(&[]);
        let other = ask(&rig, "198.51.100.1").await;
        let first = ask(&rig, "192.0.2.9").await;
        let mut last = None;
        for _ in 0..MOST_PER_ADDRESS * 3 {
            rig.pass(1);
            last = Some(ask(&rig, "192.0.2.9").await);
        }
        assert_eq!(rig.store.data().codes.len(), MOST_PER_ADDRESS + 1);
        assert!(!works(&rig, &first).await, "the oldest went");
        assert!(works(&rig, &last.expect("made")).await);
        assert!(works(&rig, &other).await, "another address is not touched");
    });
}

#[test]
fn without_an_address_only_the_limit_of_all_counts() {
    run(async {
        let rig = rig(&[]);
        let mut all = Vec::new();
        for _ in 0..MOST_PER_ADDRESS + 2 {
            all.push(passkeys::login_options(&rig.state, None).await.expect("challenge"));
        }
        assert!(works(&rig, &all[0]).await);
    });
}
