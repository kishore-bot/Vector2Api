//! The growing lock. It stops guessing and cannot keep the owner out for ever.

use super::helpers::{PASSWORD, Rig, rig, run};
use crate::fault::Fault;
use crate::flows::sign_in;
use crate::secret::Secret;

async fn attempt(rig: &Rig, name: &str, password: &str, address: Option<&str>) -> Result<(), Fault> {
    sign_in::log_in(&rig.state, name, &Secret::new(password.into()), "", address, None).await.map(drop)
}

async fn wrong(rig: &Rig, times: usize, address: Option<&str>) {
    for _ in 0..times {
        assert!(attempt(rig, "ann", "not the password", address).await.is_err());
    }
}

#[test]
fn five_wrong_passwords_lock_and_the_lock_ends() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        wrong(&rig, 5, None).await;
        assert!(attempt(&rig, "ann", PASSWORD, None).await.is_err(), "locked");
        rig.pass(61);
        assert!(attempt(&rig, "ann", PASSWORD, None).await.is_ok());
    });
}

#[test]
fn trying_during_a_lock_does_not_make_it_longer() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        wrong(&rig, 5, None).await;
        wrong(&rig, 20, None).await;
        rig.pass(61);
        assert!(attempt(&rig, "ann", PASSWORD, None).await.is_ok());
    });
}

#[test]
fn an_attacker_at_one_address_does_not_lock_the_owner_out() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        wrong(&rig, 30, Some("192.0.2.66")).await;
        assert!(attempt(&rig, "ann", PASSWORD, Some("198.51.100.1")).await.is_ok());
    });
}

#[test]
fn many_addresses_do_not_lock_out_a_known_one() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        assert!(attempt(&rig, "ann", PASSWORD, Some("198.51.100.1")).await.is_ok());
        for n in 0..30 {
            wrong(&rig, 1, Some(&format!("192.0.2.{n}"))).await;
        }
        assert!(attempt(&rig, "ann", PASSWORD, Some("203.0.113.9")).await.is_err(), "a new one waits");
        assert!(attempt(&rig, "ann", PASSWORD, Some("198.51.100.1")).await.is_ok(), "the known one");
    });
}

#[test]
fn attempts_at_the_same_moment_do_not_pass_the_limit() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let one = || attempt(&rig, "ann", "not the password", None);
        drop(tokio::join!(one(), one(), one(), one(), one(), one(), one(), one()));
        let failures = rig.store.data().attempts.values().map(|a| a.failures).max();
        assert_eq!(failures, Some(5));
        assert!(attempt(&rig, "ann", PASSWORD, None).await.is_err());
    });
}

#[test]
fn an_unknown_name_is_counted_like_a_known_one() {
    run(async {
        let rig = rig(&[]);
        for _ in 0..3 {
            assert!(attempt(&rig, "nobody", PASSWORD, None).await.is_err());
        }
        assert_eq!(rig.store.data().attempts.values().map(|a| a.failures).max(), Some(3));
    });
}

#[test]
fn addresses_of_one_ipv6_network_count_as_one() {
    use crate::flows::gate::address_key;
    assert_eq!(address_key("2001:db8::1"), address_key("2001:db8::2"));
    assert_ne!(address_key("2001:db8::1"), address_key("2001:db8:1::1"));
    assert_eq!(address_key("::ffff:192.0.2.1").as_deref(), Some("192.0.2.1"));
    assert_eq!(address_key("not an address"), None);
}

#[test]
fn a_right_login_at_a_busy_address_does_not_keep_it_locked() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        rig.account("bob", &[]).await;
        let office = Some("192.0.2.7");
        for n in 0..50 {
            assert!(attempt(&rig, &format!("nobody{n}"), PASSWORD, office).await.is_err());
        }
        rig.pass(61);
        assert!(attempt(&rig, "ann", PASSWORD, office).await.is_ok());
        assert!(attempt(&rig, "bob", PASSWORD, office).await.is_ok(), "at once");
    });
}
