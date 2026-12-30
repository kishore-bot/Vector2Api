//! Login and refresh tokens.

use super::helpers::{PASSWORD, rig, run};
use crate::fault::{FAILED_LOGIN, Fault};
use crate::flows::{session, sign_in};
use crate::secret::Secret;

async fn attempt(rig: &super::helpers::Rig, name: &str, password: &str) -> Result<(), Fault> {
    sign_in::log_in(&rig.state, name, &Secret::new(password.into()), "", None, None).await.map(drop)
}

#[test]
fn a_refresh_token_works_once_and_reuse_ends_the_session() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let first = rig.log_in("ann").await;
        let second = session::refresh(&rig.state, first.refresh.expose(), None).await.expect("next");
        assert!(session::refresh(&rig.state, first.refresh.expose(), None).await.is_err(), "used");
        assert!(session::refresh(&rig.state, second.refresh.expose(), None).await.is_err(), "session ended");
        assert!(rig.store.data().sessions.is_empty());
    });
}

#[test]
fn two_refreshes_at_once_never_both_win() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let token = rig.log_in("ann").await.refresh;
        let (a, b) = tokio::join!(
            session::refresh(&rig.state, token.expose(), None),
            session::refresh(&rig.state, token.expose(), None)
        );
        assert!(a.is_ok() != b.is_ok());
    });
}

#[test]
fn an_old_session_and_a_new_password_end_refreshing() {
    run(async {
        let rig = rig(&[("refresh", "60s".into())]);
        let ann = rig.account("ann", &[]).await;
        let token = rig.log_in("ann").await.refresh;
        rig.pass(61);
        assert!(session::refresh(&rig.state, token.expose(), None).await.is_err());
        let token = rig.log_in("ann").await.refresh;
        let old = Secret::new(PASSWORD.into());
        let new = Secret::new("another long password".into());
        let fresh = sign_in::change_password(&rig.state, &super::helpers::caller(&ann), &old, &new, "", None, None)
            .await
            .expect("changed");
        assert!(session::refresh(&rig.state, token.expose(), None).await.is_err(), "the other session ended");
        assert!(session::refresh(&rig.state, fresh.refresh.expose(), None).await.is_ok());
    });
}

#[test]
fn every_failed_login_is_the_same_answer() {
    run(async {
        let rig = rig(&[]);
        rig.account("ann", &[]).await;
        let off = rig.account("bob", &[]).await;
        crate::flows::admin::set_enabled(&rig.state, "acme", &off.id, false).await.expect("off");
        let refused = Err(Fault::Forbidden(FAILED_LOGIN));
        assert_eq!(attempt(&rig, "ann", "wrong password 1").await, refused);
        assert_eq!(attempt(&rig, "nobody", PASSWORD).await, refused);
        assert_eq!(attempt(&rig, "not a name!", PASSWORD).await, refused);
        assert_eq!(attempt(&rig, "bob", PASSWORD).await, refused);
        assert_eq!(attempt(&rig, "ann", PASSWORD).await, Ok(()));
    });
}

#[test]
fn an_old_hash_is_made_new_at_the_login() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        rig.store.data().accounts.get_mut(&ann.id).expect("there").password =
            "scrypt$32768$8$1$AAECAwQFBgcICQoLDA0ODw==$xy6UCICz8Vv/P6JqOkkUD4DOmhxN0tXSe6sQAUBxupQ=".into();
        rig.log_in("ann").await;
        assert!(rig.store.data().accounts[&ann.id].password.starts_with("$argon2id$"));
        rig.log_in("ann").await;
    });
}

#[test]
fn tokens_and_hashes_are_not_printed() {
    run(async {
        let rig = rig(&[]);
        let ann = rig.account("ann", &[]).await;
        let tokens = rig.log_in("ann").await;
        let printed = format!("{tokens:?} {ann:?} {:?}", rig.state.config);
        assert!(!printed.contains(tokens.refresh.expose()));
        assert!(!printed.contains(tokens.access.expose()));
        assert!(!printed.contains("argon2"));
    });
}

#[test]
fn a_session_ends_when_it_is_idle_and_at_the_latest_after_its_total_time() {
    run(async {
        let rig = rig(&[("access", "60s".into()), ("idle", "100s".into()), ("refresh", "250s".into())]);
        rig.account("ann", &[]).await;
        let idle = rig.log_in("ann").await;
        assert_eq!(idle.refresh_expires_in, 100);
        rig.pass(101);
        assert!(session::refresh(&rig.state, idle.refresh.expose(), None).await.is_err(), "not used");
        let mut tokens = rig.log_in("ann").await;
        for _ in 0..2 {
            rig.pass(90);
            tokens = session::refresh(&rig.state, tokens.refresh.expose(), None).await.expect("in use");
        }
        // 70 seconds are left of the 250: no token gets more.
        assert_eq!((tokens.expires_in, tokens.refresh_expires_in), (60, 70));
        rig.pass(71);
        assert!(session::refresh(&rig.state, tokens.refresh.expose(), None).await.is_err(), "the total time");
    });
}

#[test]
fn idle_must_be_longer_than_access() {
    for (idle, good) in [("15m", false), ("16m", true), ("31d", false)] {
        let pairs = vec![("idle".to_owned(), idle.into())];
        assert_eq!(crate::settings::Config::from_pairs(pairs).is_ok(), good, "{idle}");
    }
}
